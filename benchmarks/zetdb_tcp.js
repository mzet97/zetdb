import { Socket } from 'k6/x/tcp';
import { check } from 'k6';
import { Counter, Rate, Trend } from 'k6/metrics';

export const options = {
  vus: Number(__ENV.VUS || 2),
  iterations: Number(__ENV.ITERATIONS || 100),
  summaryTrendStats: ['avg', 'med', 'p(90)', 'p(95)', 'max'],
};

const host = __ENV.ZETDB_HOST || '127.0.0.1';
const port = Number(__ENV.ZETDB_PORT || 6379);
const keyPrefix = __ENV.KEY_PREFIX || `zetdb-k6-${Date.now()}`;
const responseLatency = new Trend('zetdb_resp_command_latency_ms', true);
const operations = new Counter('zetdb_resp_operations');
const responseErrors = new Rate('zetdb_resp_errors');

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

async function command(client, name, frame, expected) {
  const started = Date.now();
  operations.add(1, { command: name });
  let actual;
  try {
    actual = await client.request(frame);
  } catch (_) {
    responseLatency.add(Date.now() - started, { command: name });
    responseErrors.add(1, { command: name });
    return;
  }
  responseLatency.add(Date.now() - started, { command: name });
  const ok = check(actual, { [`RESP ${name}`]: (response) => response === expected });
  responseErrors.add(ok ? 0 : 1, { command: name });
}

export default async function () {
  const client = await connect();
  const key = `${keyPrefix}-${__VU}`;
  const value = `v-${__ITER}`;
  try {
    await command(client, 'PING', resp(['PING']), '+PONG\r\n');
    await command(client, 'SET', resp(['SET', key, value]), '+OK\r\n');
    await command(client, 'GET', resp(['GET', key]), `$${value.length}\r\n${value}\r\n`);
    await command(client, 'DEL', resp(['DEL', key]), ':1\r\n');
  } finally {
    client.close();
  }
}
