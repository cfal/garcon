const loopback = '127.0.0.1,localhost,::1';
const current = process.env.no_proxy || process.env.NO_PROXY;

process.env.NO_PROXY = process.env.no_proxy = current ? `${current},${loopback}` : loopback;
