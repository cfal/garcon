// Measures the pinned runtime's round-trip depth with generated arrays and objects.
const cases = [
  ['array', '[', ']'],
  ['object', '{"x":', '}'],
  ['alternating', '[{"x":', '}]'],
] as const;

const probeLimit = 1_048_576;
for (const [shape, opening, closing] of cases) {
  const step = shape === 'alternating' ? 2 : 1;
  const text = (depth: number) => opening.repeat(depth / step) + '0' + closing.repeat(depth / step);
  const probe = (depth: number, stringify: boolean) => {
    try {
      const input = text(depth);
      const value: unknown = JSON.parse(input);
      return !stringify || JSON.stringify(value) === input ? null : 'different output';
    } catch (error) {
      return String(error);
    }
  };
  const limit = (stringify: boolean) => {
    let lower = 0;
    let upper = 1_024;
    for (;;) {
      const error = probe(upper * step, stringify);
      Bun.gc(true);
      if (error) break;
      lower = upper;
      if (upper * step >= probeLimit) return { atLeast: lower * step };
      upper *= 2;
    }
    while (upper - lower > 1) {
      const next = (lower + upper) >>> 1;
      if (probe(next * step, stringify)) upper = next;
      else lower = next;
      Bun.gc(true);
    }
    return { maximum: lower * step, firstFailure: upper * step, error: probe(upper * step, stringify) };
  };
  console.log(JSON.stringify({ bun: Bun.version, shape, parse: limit(false), roundTrip: limit(true) }));
}
