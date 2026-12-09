//! Wisp v1 packet codec.
//!
//! Every packet is `[type u8][stream id u32 LE][payload]`; see the protocol at
//! <https://github.com/MercuryWorkshop/wisp-protocol/blob/f01af89902f48c720f9c2f5c9c2404194f01856e/protocol.md>.
//! Version 1 has no INFO handshake: the server opens with CONTINUE on stream 0.

const CONNECT: u8 = 0x01;
const DATA: u8 = 0x02;
const CONTINUE: u8 = 0x03;
const CLOSE: u8 = 0x04;
const INFO: u8 = 0x05;
const HEADER_BYTES: usize = 5;
const MAX_HOSTNAME_BYTES: usize = 253;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StreamKind {
    Tcp,
    Udp,
}

/// Close reasons the server sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum CloseReason {
    Voluntary = 0x02,
    NetworkError = 0x03,
    InvalidInfo = 0x41,
    Unreachable = 0x42,
    ConnectTimeout = 0x43,
    Refused = 0x44,
    Throttled = 0x49,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ClientPacket<'a> {
    Connect {
        stream: u32,
        kind: StreamKind,
        port: u16,
        host: &'a str,
    },
    Data {
        stream: u32,
        payload: &'a [u8],
    },
    Close {
        stream: u32,
    },
    /// CONTINUE and INFO carry nothing a v1 server acts on.
    Ignored,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PacketError {
    /// The stream ID is known, so the server answers with CLOSE.
    Invalid { stream: u32 },
    /// The packet cannot be attributed to a stream.
    Malformed,
}

pub(crate) fn parse(packet: &[u8]) -> Result<ClientPacket<'_>, PacketError> {
    if packet.len() < HEADER_BYTES {
        return Err(PacketError::Malformed);
    }
    let stream = u32::from_le_bytes([packet[1], packet[2], packet[3], packet[4]]);
    let payload = &packet[HEADER_BYTES..];
    match packet[0] {
        CONNECT => {
            let invalid = PacketError::Invalid { stream };
            if stream == 0 || payload.len() < 3 {
                return Err(invalid);
            }
            let kind = match payload[0] {
                0x01 => StreamKind::Tcp,
                0x02 => StreamKind::Udp,
                _ => return Err(invalid),
            };
            let port = u16::from_le_bytes([payload[1], payload[2]]);
            let host =
                std::str::from_utf8(&payload[3..]).map_err(|_| PacketError::Invalid { stream })?;
            if port == 0 || host.is_empty() || host.len() > MAX_HOSTNAME_BYTES {
                return Err(PacketError::Invalid { stream });
            }
            Ok(ClientPacket::Connect {
                stream,
                kind,
                port,
                host,
            })
        }
        DATA if stream != 0 => Ok(ClientPacket::Data { stream, payload }),
        CLOSE if stream != 0 => Ok(ClientPacket::Close { stream }),
        CONTINUE | INFO => Ok(ClientPacket::Ignored),
        _ => Err(PacketError::Malformed),
    }
}

fn packet(kind: u8, stream: u32, payload: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(HEADER_BYTES + payload.len());
    bytes.push(kind);
    bytes.extend_from_slice(&stream.to_le_bytes());
    bytes.extend_from_slice(payload);
    bytes
}

pub(crate) fn data(stream: u32, payload: &[u8]) -> Vec<u8> {
    packet(DATA, stream, payload)
}

pub(crate) fn continue_with(stream: u32, credit: u32) -> Vec<u8> {
    packet(CONTINUE, stream, &credit.to_le_bytes())
}

pub(crate) fn close(stream: u32, reason: CloseReason) -> Vec<u8> {
    packet(CLOSE, stream, &[reason as u8])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn connect(stream: u32, kind: u8, port: u16, host: &str) -> Vec<u8> {
        let mut payload = vec![kind];
        payload.extend_from_slice(&port.to_le_bytes());
        payload.extend_from_slice(host.as_bytes());
        packet(CONNECT, stream, &payload)
    }

    #[test]
    fn parses_client_packets() {
        assert_eq!(
            parse(&connect(7, 1, 443, "example.org")),
            Ok(ClientPacket::Connect {
                stream: 7,
                kind: StreamKind::Tcp,
                port: 443,
                host: "example.org"
            })
        );
        assert_eq!(
            parse(&connect(8, 2, 53, "1.1.1.1")),
            Ok(ClientPacket::Connect {
                stream: 8,
                kind: StreamKind::Udp,
                port: 53,
                host: "1.1.1.1"
            })
        );
        assert_eq!(
            parse(&data(7, b"hi")),
            Ok(ClientPacket::Data {
                stream: 7,
                payload: b"hi"
            })
        );
        assert_eq!(
            parse(&close(7, CloseReason::Voluntary)),
            Ok(ClientPacket::Close { stream: 7 })
        );
        assert_eq!(parse(&continue_with(0, 4)), Ok(ClientPacket::Ignored));
    }

    #[test]
    fn rejects_invalid_connects_with_their_stream_and_malformed_packets() {
        for invalid in [
            connect(7, 3, 80, "example.org"),
            connect(7, 1, 0, "example.org"),
            connect(7, 1, 80, ""),
            connect(7, 1, 80, &"a".repeat(254)),
            packet(CONNECT, 7, &[1, 80]),
        ] {
            assert_eq!(parse(&invalid), Err(PacketError::Invalid { stream: 7 }));
        }
        assert_eq!(
            parse(&connect(0, 1, 80, "example.org")),
            Err(PacketError::Invalid { stream: 0 })
        );
        assert_eq!(parse(&[CONNECT, 1, 0]), Err(PacketError::Malformed));
        assert_eq!(parse(&data(0, b"x")), Err(PacketError::Malformed));
        assert_eq!(parse(&packet(0x7f, 1, b"")), Err(PacketError::Malformed));
    }

    #[test]
    fn encodes_server_packets_little_endian() {
        assert_eq!(
            continue_with(0, 64),
            vec![CONTINUE, 0, 0, 0, 0, 64, 0, 0, 0]
        );
        assert_eq!(
            close(0x0102_0304, CloseReason::Refused),
            vec![CLOSE, 4, 3, 2, 1, 0x44]
        );
        assert_eq!(data(1, b"ok"), vec![DATA, 1, 0, 0, 0, b'o', b'k']);
    }
}
