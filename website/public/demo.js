const encode = text => new TextEncoder().encode(text);

// src/machine/image.rs stores the four section lengths after the body, excluding the runner.
export function body(parts, recipe) {
  const sections = [...parts, recipe].map(encode);
  const lengths = new DataView(new ArrayBuffer(16));
  sections.slice(1).forEach((section, index) => lengths.setUint32(index * 4, section.length, true));
  return new Uint8Array([...sections.flatMap(section => Array.from(section)), ...new Uint8Array(lengths.buffer)]);
}

export function pack(machines, name, previous) {
  // The host reuses the runner, kernel, root and compiler. In the demo their sizes are fixed.
  let parts = machines.parts;
  if (previous) {
    let offset = 0;
    parts = parts.map(part => {
      const start = offset;
      offset += encode(part).length;
      return new TextDecoder().decode(previous.slice(start, offset));
    });
  }
  const { recipe, digest } = machines[name];
  return new Uint8Array([...body(parts, recipe), ...digest, ...encode(machines.tag)]);
}

export function compare(first, second) {
  const positions = [];
  for (let i = 0; i < Math.max(first.length, second.length); i++) {
    if (first[i] !== second[i]) positions.push(i);
  }
  return positions;
}
