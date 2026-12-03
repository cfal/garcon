import net from 'node:net';

/**
 * A CLI request to a loopback controller or gateway never goes through a
 * proxy, whatever HTTP_PROXY, HTTPS_PROXY, ALL_PROXY and NO_PROXY say, so its
 * bearer token stays on the host. Any other target keeps the environment's
 * proxy handling.
 */
export function cliRequestInit(url: string, init: BunFetchRequestInit): BunFetchRequestInit {
  if (!isLoopbackRequestHost(new URL(url).hostname)) return init;
  return { ...init, proxy: false };
}

/**
 * The literal name localhost in any case, with or without a trailing dot,
 * 127.0.0.0/8, ::1 and IPv4-mapped loopback. Another name, foo.localhost
 * included, reaches loopback only if the resolver says so, so it is not
 * treated as loopback here.
 */
export function isLoopbackRequestHost(hostname: string): boolean {
  const host = hostname.toLowerCase().replace(/^\[|\]$/g, '');
  if (host === 'localhost' || host === 'localhost.') return true;
  if (net.isIPv4(host)) return host.startsWith('127.');
  const groups = net.isIPv6(host) ? ipv6Groups(host) : undefined;
  if (!groups) return false;
  const leadingZeros = (count: number) => groups.slice(0, count).every((group) => group === 0);
  if (leadingZeros(7)) return groups[7] === 1;
  return leadingZeros(5) && groups[5] === 0xffff && groups[6]! >> 8 === 127;
}

function ipv6Groups(address: string): number[] | undefined {
  const dotted = address.match(/^(.*:)(\d+)\.(\d+)\.(\d+)\.(\d+)$/);
  const text = dotted
    ? `${dotted[1]}${((Number(dotted[2]) << 8) | Number(dotted[3])).toString(16)}:${((Number(dotted[4]) << 8) | Number(dotted[5])).toString(16)}`
    : address;
  const [head = '', tail] = text.split('::');
  const parse = (part: string) => (part ? part.split(':').map((group) => Number.parseInt(group, 16)) : []);
  const front = parse(head);
  const back = tail === undefined ? [] : parse(tail);
  const groups = tail === undefined
    ? front
    : [...front, ...new Array<number>(8 - front.length - back.length).fill(0), ...back];
  return groups.length === 8 ? groups : undefined;
}
