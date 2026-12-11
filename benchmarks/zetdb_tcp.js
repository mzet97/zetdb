import { Socket } from 'k6/x/tcp';
import { check } from 'k6';
import { Counter, Rate, Trend } from 'k6/metrics';

const vus = Number(__ENV.VUS || 2);
const iterationsPerVu = Number(__ENV.ITERATIONS || 100);
const batchSize = Number(__ENV.BATCH_SIZE || 100);

export const options = {
  scenarios: {
    default: {
      executor: 'per-vu-iterations',
      vus,
      iterations: iterationsPerVu,
    },
  },
  summaryTrendStats: ['avg', 'med', 'p(90)', 'p(95)', 'max'],
};

const host = __ENV.ZETDB_HOST || '127.0.0.1';
const port = Number(__ENV.ZETDB_PORT || 6379);
const keyPrefix = __ENV.KEY_PREFIX || `zetdb-k6-${Date.now()}`;
const preseeded = __ENV.PRESEEDED === '1';
const selectedCommand = (__ENV.COMMAND || 'PING').toUpperCase();
const allCommands = ['PING', 'SET', 'GET', 'DEL', 'INCR'];
const allMode = selectedCommand === 'ALL';
const iterationsPerCommand = allMode ? iterationsPerVu / allCommands.length : iterationsPerVu;
const batchesPerCommand = iterationsPerCommand;
const commandMetrics = {};
for (const command of allCommands) {
  const metricCommand = command.toLowerCase();
  commandMetrics[command] = {
    batchLatency: new Trend(`zetdb_${metricCommand}_batch_latency_ms`, true),
    operations: new Counter(`zetdb_${metricCommand}_operations`),
    errors: new Rate(`zetdb_${metricCommand}_errors`),
    throughput: new Trend(`zetdb_${metricCommand}_throughput_ops_s`),
  };
}
let activeCommand;
let commandStartedAt;
let commandOperations = 0;

if (!allMode && !allCommands.includes(selectedCommand)) {
  throw new Error(`Unsupported COMMAND: ${selectedCommand}`);
}
if (allMode && (vus !== 1 || !Number.isInteger(iterationsPerCommand))) {
  throw new Error('COMMAND=ALL requires VUS=1 and ITERATIONS divisible by 5');
}

function resp(args) {
  return `*${args.length}\r\n${args.map((arg) => `$${arg.length}\r\n${arg}\r\n`).join('')}`;
}

function parseResponse(buffer) {
  const lineEnd = buffer.indexOf('\r\n');
  if (lineEnd < 0) return null;

  const type = buffer[0];
  if (type === '+' || type === '-' || type === ':') {
    return { frame: buffer.slice(0, lineEnd + 2), rest: buffer.slice(lineEnd + 2) };
  }
  if (type === '$') {
    const length = Number(buffer.slice(1, lineEnd));
    if (length === -1) return { frame: buffer.slice(0, lineEnd + 2), rest: buffer.slice(lineEnd + 2) };
    if (!Number.isInteger(length) || length < 0) throw new Error(`Invalid RESP bulk length: ${length}`);
    const frameEnd = lineEnd + 2 + length + 2;
    if (buffer.length < frameEnd) return null;
    return { frame: buffer.slice(0, frameEnd), rest: buffer.slice(frameEnd) };
  }
  throw new Error(`Unexpected RESP response type: ${type}`);
}

async function connect() {
  const socket = new Socket();
  let buffer = '';
  let waiters = [];

  const drain = () => {
    while (waiters.length > 0) {
      const parsed = parseResponse(buffer);
      if (!parsed) return;
      buffer = parsed.rest;
      waiters.shift().resolve(parsed.frame);
    }
  };

  socket.on('data', (data) => {
    for (const byte of data) buffer += String.fromCharCode(byte);
    drain();
  });
  socket.on('error', (error) => {
    for (const waiter of waiters) waiter.reject(error);
    waiters = [];
  });
  socket.on('timeout', () => {
    const error = new Error('Timed out waiting for a ZetDB response');
    for (const waiter of waiters) waiter.reject(error);
    waiters = [];
    socket.destroy();
  });
  socket.setTimeout(10_000);
  await socket.connect(port, host);

  return {
    socket,
    close() {
      socket.destroy();
    },
    async request(frame) {
      const response = new Promise((resolve, reject) => waiters.push({ resolve, reject }));
      await socket.write(frame);
      return response;
    },
    async pipeline(frames) {
      const responses = frames.map(() => new Promise((resolve, reject) => waiters.push({ resolve, reject })));
      await socket.write(frames.join(''));
      return Promise.all(responses);
    },
  };
}

async function request(client, args) {
  return client.request(resp(args));
}

export async function setup() {
  if ((selectedCommand !== 'GET' && selectedCommand !== 'DEL') || preseeded) return { keyPrefix };

  const client = await connect();
  const count = vus * iterationsPerVu * batchSize;
  try {
    for (let index = 1; index <= count; index += 1) {
      await client.request(resp(['SET', `${keyPrefix}-${index}`, 'v']));
    }
  } finally {
    client.close();
  }
  return { keyPrefix };
}

export default async function (data) {
  const command = allMode ? allCommands[Math.floor(__ITER / iterationsPerCommand)] : selectedCommand;
  const metrics = commandMetrics[command];
  if (command !== activeCommand) {
    activeCommand = command;
    commandStartedAt = Date.now();
    commandOperations = 0;
  }

  const started = Date.now();
  let client;
  const frames = [];
  const expected = [];
  for (let offset = 0; offset < batchSize; offset += 1) {
    const iterationInCommand = allMode ? __ITER % iterationsPerCommand : __ITER;
    const index = (__VU - 1) * iterationsPerCommand * batchSize + iterationInCommand * batchSize + offset + 1;
    const key = `${data.keyPrefix}-${index}`;
    let args;
    let response;
    switch (command) {
      case 'PING': args = ['PING']; response = '+PONG\r\n'; break;
      case 'SET': args = ['SET', key, 'v']; response = '+OK\r\n'; break;
      case 'GET': args = ['GET', key]; response = '$1\r\nv\r\n'; break;
      case 'DEL': args = ['DEL', key]; response = ':1\r\n'; break;
      case 'INCR': args = ['INCR', key]; response = ':1\r\n'; break;
    }
    frames.push(resp(args));
    expected.push(response);
  }
  metrics.operations.add(batchSize);
  try {
    client = await connect();
    const actual = await client.pipeline(frames);
    for (let index = 0; index < actual.length; index += 1) {
      const ok = check(actual[index], { [`RESP ${command}`]: (response) => response === expected[index] });
      metrics.errors.add(ok ? 0 : 1);
    }
  } catch (_) {
    for (let index = 0; index < batchSize; index += 1) metrics.errors.add(1);
  } finally {
    if (client) client.close();
    metrics.batchLatency.add(Date.now() - started);
    commandOperations += batchSize;
    const commandEnd = allMode
      ? (__ITER + 1) % iterationsPerCommand === 0
      : __ITER === iterationsPerVu - 1;
    if (commandEnd) {
      const elapsedSeconds = Math.max((Date.now() - commandStartedAt) / 1000, 0.001);
      metrics.throughput.add(commandOperations / elapsedSeconds);
    }
  }
}

export async function teardown(data) {
  if (selectedCommand !== 'GET' || preseeded) return;
  const client = await connect();
  const count = vus * iterationsPerVu * batchSize;
  try {
    for (let index = 1; index <= count; index += 1) {
      await client.request(resp(['DEL', `${data.keyPrefix}-${index}`]));
    }
  } finally {
    client.close();
  }
}
