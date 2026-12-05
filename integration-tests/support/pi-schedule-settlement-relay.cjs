#!/usr/bin/env node
'use strict';

const { spawn } = require('node:child_process');
const { once } = require('node:events');
const { connect } = require('node:net');

const args = process.argv.slice(2);
const command = '<garcon-schedule every="5m" busy="skip" />';
const relay = args.some((arg, index) => arg === '--mode' && args[index + 1] === 'rpc');
const child = spawn(process.env.GARCON_TEST_REAL_PI, args, {
  stdio: ['inherit', relay ? 'pipe' : 'inherit', 'inherit'],
});
for (const signal of ['SIGINT', 'SIGTERM']) {
  process.on(signal, () => child.kill(signal));
}

async function releaseFromFixture(frame) {
  const socket = connect(Number(process.env.GARCON_TEST_PI_SETTLE_PORT), '127.0.0.1');
  await once(socket, 'connect');
  const release = once(socket, 'end');
  socket.write(frame);
  await release;
}

async function forward() {
  let pending = Buffer.alloc(0);
  let commandEmitted = false;
  let held = false;
  const write = async bytes => {
    if (!process.stdout.write(bytes)) await once(process.stdout, 'drain');
  };
  for await (const bytes of child.stdout) {
    pending = Buffer.concat([pending, bytes]);
    for (let lf; (lf = pending.indexOf(10)) !== -1;) {
      const line = pending.subarray(0, lf + 1);
      pending = pending.subarray(lf + 1);
      let event;
      try { event = JSON.parse(line); } catch { /* Keep unknown output in order too. */ }
      if (!held && commandEmitted && event?.type === 'agent_settled') {
        held = true;
        await releaseFromFixture(line);
      }
      await write(line);
      if (event?.type === 'message_end' && event.message?.role === 'assistant'
          && Array.isArray(event.message.content)
          && event.message.content.some(part => part.type === 'text' && part.text === command)) {
        commandEmitted = true;
      }
    }
  }
  if (pending.length) await write(pending);
}

const exit = once(child, 'exit');
Promise.all([exit, relay ? forward() : undefined]).then(([[code, signal]]) => {
  if (signal) {
    process.removeAllListeners(signal);
    process.kill(process.pid, signal);
  } else process.exitCode = code;
}).catch(error => {
  console.error(error);
  child.kill();
  process.exitCode = 1;
});
