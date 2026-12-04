// A streaming ZIP writer for downloads of several items. Entries are
// stored without compression, since Drive content is mostly compressed
// already, and sizes follow in data descriptors, so nothing is buffered.
// ZIP64 fields are written for every entry, which every current unzip tool
// reads, so archives may exceed 4 GiB.

const CRC_TABLE = (() => {
  const table = new Uint32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    table[n] = c >>> 0;
  }
  return table;
})();

function crc32(crc, bytes) {
  crc = ~crc;
  for (let i = 0; i < bytes.length; i++) crc = CRC_TABLE[(crc ^ bytes[i]) & 0xff] ^ (crc >>> 8);
  return ~crc >>> 0;
}

function dosTime(date) {
  const year = Math.max(1980, date.getFullYear());
  return {
    time: (date.getHours() << 11) | (date.getMinutes() << 5) | (date.getSeconds() >> 1),
    date: ((year - 1980) << 9) | ((date.getMonth() + 1) << 5) | date.getDate(),
  };
}

class Bytes {
  constructor(size) {
    this.view = new DataView(new ArrayBuffer(size));
    this.at = 0;
  }
  u16(value) { this.view.setUint16(this.at, value, true); this.at += 2; return this; }
  u32(value) { this.view.setUint32(this.at, value >>> 0, true); this.at += 4; return this; }
  u64(value) { this.view.setBigUint64(this.at, BigInt(value), true); this.at += 8; return this; }
  bytes(value) { new Uint8Array(this.view.buffer, this.at, value.length).set(value); this.at += value.length; return this; }
  done() { return new Uint8Array(this.view.buffer); }
}

export class ZipWriter {
  constructor(sink) {
    this.sink = sink;
    this.offset = 0;
    this.entries = [];
    this.current = null;
    this.names = new Set();
  }

  async emit(bytes) {
    this.offset += bytes.byteLength;
    await this.sink(bytes);
  }

  /// Starts an entry. A path ending in `/` is a folder.
  async add(path, modified = new Date()) {
    await this.close();
    let name = path;
    // Two items can share a name in Drive only across case or after a
    // rename race; keep both in the archive.
    for (let n = 2; this.names.has(name); n++) {
      name = path.endsWith("/") ? `${path.slice(0, -1)} (${n})/` : path.replace(/(\.[^./]*)?$/, ` (${n})$1`);
    }
    this.names.add(name);
    const encoded = new TextEncoder().encode(name);
    const { time, date } = dosTime(modified);
    const folder = name.endsWith("/");
    const entry = { encoded, time, date, folder, offset: this.offset, crc: 0, size: 0 };
    const header = new Bytes(30 + encoded.length + 20)
      .u32(0x04034b50).u16(45).u16(0x0808).u16(0).u16(time).u16(date)
      .u32(0).u32(0xffffffff).u32(0xffffffff).u16(encoded.length).u16(20)
      .bytes(encoded)
      .u16(0x0001).u16(16).u64(0).u64(0);
    await this.emit(header.done());
    this.current = entry;
  }

  async write(chunk) {
    const entry = this.current;
    entry.crc = crc32(entry.crc, chunk);
    entry.size += chunk.byteLength;
    await this.emit(chunk);
  }

  async close() {
    const entry = this.current;
    if (!entry) return;
    this.current = null;
    await this.emit(new Bytes(24).u32(0x08074b50).u32(entry.crc).u64(entry.size).u64(entry.size).done());
    this.entries.push(entry);
  }

  async finish() {
    await this.close();
    const start = this.offset;
    for (const entry of this.entries) {
      const record = new Bytes(46 + entry.encoded.length + 28)
        .u32(0x02014b50).u16(45).u16(45).u16(0x0808).u16(0).u16(entry.time).u16(entry.date)
        .u32(entry.crc).u32(0xffffffff).u32(0xffffffff).u16(entry.encoded.length).u16(28).u16(0)
        .u16(0).u16(0).u32(entry.folder ? 0x10 : 0).u32(0xffffffff)
        .bytes(entry.encoded)
        .u16(0x0001).u16(24).u64(entry.size).u64(entry.size).u64(entry.offset);
      await this.emit(record.done());
    }
    const size = this.offset - start;
    const end = this.offset;
    const count = this.entries.length;
    await this.emit(new Bytes(56 + 20 + 22)
      // ZIP64 end of central directory record and locator.
      .u32(0x06064b50).u64(44).u16(45).u16(45).u32(0).u32(0).u64(count).u64(count).u64(size).u64(start)
      .u32(0x07064b50).u32(0).u64(end).u32(1)
      .u32(0x06054b50).u16(0).u16(0).u16(Math.min(count, 0xffff)).u16(Math.min(count, 0xffff))
      .u32(0xffffffff).u32(0xffffffff).u16(0)
      .done());
  }
}
