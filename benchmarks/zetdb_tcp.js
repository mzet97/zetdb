import { Socket } from 'k6/x/tcp';
import { check } from 'k6';
import { Counter, Rate, Trend } from 'k6/metrics';

const vus = Number(__ENV.VUS || 2);
const iterationsPerVu = Number(__ENV.ITERATIONS || 100);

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
const metricCommand = selectedCommand.toLowerCase();
const responseLatency = new Trend(`zetdb_${metricCommand}_latency_ms`, true);
const operations = new Counter(`zetdb_${metricCommand}_operations`);
const responseErrors = new Rate(`zetdb_${metricCommand}_errors`);

if (!['PING', 'SET', 'GET', 'DEL'].includes(selectedCommand)) {
  throw new Error(`Unsupported COMMAND: ${selectedCommand}`);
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
  };
}

async function request(client, args) {
  return client.request(resp(args));
}

export async function setup() {
  if ((selectedCommand !== 'GET' && selectedCommand !== 'DEL') || preseeded) return { keyPrefix };

  const client = await connect();
  const count = vus * iterationsPerVu;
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
  operations.add(1);
  const started = Date.now();
  let ok = false;
  let client;
  try {
    client = await connect();
    const key = `${data.keyPrefix}-${(__VU - 1) * iterationsPerVu + __ITER + 1}`;
    const value = 'v';
    let args;
    let expected;
    switch (selectedCommand) {
      case 'PING': args = ['PING']; expected = '+PONG\r\n'; break;
      case 'SET': args = ['SET', key, value]; expected = '+OK\r\n'; break;
      case 'GET': args = ['GET', key]; expected = '$1\r\nv\r\n'; break;
      case 'DEL': args = ['DEL', key]; expected = ':1\r\n'; break;
    }
    const actual = await request(client, args);
    ok = check(actual, { [`RESP ${selectedCommand}`]: (response) => response === expected });
  } finally {
    if (client) client.close();
    responseLatency.add(Date.now() - started);
    responseErrors.add(ok ? 0 : 1);
  }
}

export async function teardown(data) {
  if (selectedCommand !== 'GET' || preseeded) return;
  const client = await connect();
  const count = vus * iterationsPerVu;
  try {
    for (let index = 1; index <= count; index += 1) {
      await client.request(resp(['DEL', `${data.keyPrefix}-${index}`]));
    }
  } finally {
    client.close();
  }
}
