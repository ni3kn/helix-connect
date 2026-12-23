// The binary messages of a remote desktop session (helix_rdp::frame): little-endian,
// byte 0 is the type. Pixel data stays a view on the received buffer: no copies.

export interface RdpRect {
  x: number;
  y: number;
  w: number;
  h: number;
  /** w·h·4 bytes RGBA, ready for `new ImageData`. */
  data: Uint8ClampedArray<ArrayBuffer>;
}

export type RdpMessage =
  | { type: "frame"; rects: RdpRect[] }
  | { type: "desktopSize"; width: number; height: number }
  | { type: "cursor"; width: number; height: number; hotX: number; hotY: number; data: Uint8ClampedArray<ArrayBuffer> }
  | { type: "cursorHidden" }
  | { type: "cursorDefault" }
  | { type: "clipboardUnavailable" }
  | { type: "unknown"; tag: number };

export function decodeMessage(buf: ArrayBuffer): RdpMessage {
  const view = new DataView(buf);
  const tag = view.getUint8(0);
  const u16 = (at: number) => view.getUint16(at, true);
  switch (tag) {
    case 1: {
      const rects: RdpRect[] = [];
      let at = 3;
      for (let i = 0, n = u16(1); i < n; i++) {
        const [x, y, w, h] = [u16(at), u16(at + 2), u16(at + 4), u16(at + 6)];
        at += 8;
        rects.push({ x, y, w, h, data: new Uint8ClampedArray(buf, at, w * h * 4) });
        at += w * h * 4;
      }
      return { type: "frame", rects };
    }
    case 2:
      return { type: "desktopSize", width: u16(1), height: u16(3) };
    case 3: {
      const [width, height] = [u16(1), u16(3)];
      return {
        type: "cursor",
        width,
        height,
        hotX: u16(5),
        hotY: u16(7),
        data: new Uint8ClampedArray(buf, 9, width * height * 4),
      };
    }
    case 4:
      return { type: "cursorHidden" };
    case 5:
      return { type: "cursorDefault" };
    case 6:
      return { type: "clipboardUnavailable" };
    default:
      return { type: "unknown", tag };
  }
}
