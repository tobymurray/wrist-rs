// A release's module, as sim/src/lib.rs exports it.
export const WIDTH = 240, HEIGHT = 240;

export class Watch {
  static async load(bytes) {
    const { instance } = await WebAssembly.instantiate(bytes, {});
    return new Watch(instance.exports);
  }

  constructor(exports) {
    this.exports = exports;
    Object.assign(this, this.json(exports.describe()));
  }

  json(at) {
    return JSON.parse(new TextDecoder().decode(new Uint8Array(this.exports.memory.buffer, at, this.exports.length())));
  }

  tick(ms, localSeconds) { this.exports.tick(ms, localSeconds ?? NaN); }
  button(at, down) { this.exports.button(at, down ? 1 : 0); }
  set(control, value) { this.exports.set(control, value); }
  show(page) { this.exports.show(page); }
  state() { return this.json(this.exports.state()); }

  // A byte a pixel, 0bAABBGGRR.
  frame() { return new Uint8Array(this.exports.memory.buffer, this.exports.frame(), WIDTH * HEIGHT); }

  paint(rgba) {
    this.frame().forEach((p, i) => {
      for (let c = 0; c < 4; c++) rgba[4 * i + c] = (p >> (2 * c) & 3) * 85;
    });
  }
}
