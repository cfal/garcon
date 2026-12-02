if (process.argv.slice(2).join(' ') !== 'login status') throw new Error('Unexpected synthetic command');
switch (process.env.SYNTHETIC_MODE) {
  case 'chatgpt': console.log('Logged in using ChatGPT'); break;
  case 'api-key': console.log('Logged in using an API key'); break;
  case 'configured-key':
  case 'not-logged-in': console.error('Not logged in'); process.exitCode = 1; break;
  case 'failure': console.error('Synthetic fault'); process.exitCode = 9; break;
  case 'timeout': await Bun.sleep(2_000); break;
}
