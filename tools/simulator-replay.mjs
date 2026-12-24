// The module given, driven by standard input as the adapters' native programs are, for test-simulator.py.
import { readFileSync, writeSync } from 'node:fs';

const source = readFileSync(new URL('../site/simulator/watch.js', import.meta.url), 'utf8');
const { Watch } = await import(`data:text/javascript,${encodeURIComponent(source)}`);
const watch = await Watch.load(readFileSync(process.argv[2]));

function write(bytes) {
  for (let at = 0; at < bytes.length;) at += writeSync(1, bytes, at);
}

if (process.argv[3] === 'describe') {
  const { real, pages, controls } = watch;
  write(Buffer.from(JSON.stringify({ real, pages, controls })));
} else {
  const out = [];
  for (const line of readFileSync(0, 'utf8').split('\n').filter(Boolean)) {
    const [name, ...args] = line.split(' ');
    watch[name](...args.map(Number));
    out.push(Buffer.from(watch.frame()));
    const at = watch.exports.state(), length = watch.exports.length();
    const size = Buffer.alloc(4);
    size.writeUInt32LE(length);
    out.push(size, Buffer.from(new Uint8Array(watch.exports.memory.buffer, at, length)));
  }
  write(Buffer.concat(out));
}
