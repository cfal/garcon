const args = process.argv.slice(2);
const outputIndex = args.indexOf('--output-last-message') + 1;
if (!outputIndex) throw new Error('Missing output path');
const outputPath = args[outputIndex];
args[outputIndex] = '<output-path>';
const prompt = await new Response(Bun.stdin.stream()).text();
const key = process.env.SYNTHETIC_KEY;
await Bun.write(process.env.SYNTHETIC_TRACE!, JSON.stringify({ args, prompt, key, outputPath }));
if (process.env.SYNTHETIC_MODE === 'file') {
  await Bun.write(outputPath, '  Synthetic last message. \n');
}
if (process.env.SYNTHETIC_MODE === 'failure') {
  console.error('Synthetic CLI failure.');
  process.exitCode = 7;
}
console.log(' Synthetic stdout. ');
