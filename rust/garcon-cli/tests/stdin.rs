use std::time::Duration;

use garcon_cli::{
    abortable_delay::abortable_delay, errors::CliExitCode, ticket_stdin::read_ticket_stdin,
};
use garcon_contract::tickets::TICKET_LIMITS;
use tokio::io::{AsyncWriteExt, duplex};
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn ticket_stdin_strips_only_the_initial_bom_and_preserves_multibyte_text() {
    let (mut writer, reader) = duplex(2);
    let chunks = [
        b"\xef".as_slice(),
        b"\xbb\xbfA\x00\xc3",
        b"\xbc\n\xef\xbb\xbf",
    ];
    let write = async move {
        for chunk in chunks {
            writer.write_all(chunk).await.unwrap();
        }
        writer.shutdown().await.unwrap();
    };
    let (_, value) = tokio::join!(write, read_ticket_stdin(reader, None));
    assert_eq!(value.unwrap(), "A\0\u{fc}\n\u{feff}");
}

#[tokio::test]
async fn ticket_stdin_counts_original_bytes_and_fails_on_invalid_utf8() {
    let limit = TICKET_LIMITS.body_bytes;
    let text = vec![b'x'; limit];
    assert_eq!(
        read_ticket_stdin(text.as_slice(), None)
            .await
            .unwrap()
            .len(),
        limit
    );
    let oversized = [b"\xef\xbb\xbf".as_slice(), &text].concat();
    for bytes in [oversized.as_slice(), b"bad\xc3\n", b"incomplete\xe2\x82"] {
        assert_eq!(
            read_ticket_stdin(bytes, None).await.unwrap_err().message,
            "stdin must be well-formed UTF-8 text of at most 48 KiB"
        );
    }
}

#[tokio::test]
async fn invalid_utf8_fails_without_waiting_for_stdin_to_close() {
    let (mut writer, reader) = duplex(2);
    writer.write_all(b"\xff").await.unwrap();
    let result =
        tokio::time::timeout(Duration::from_secs(1), read_ticket_stdin(reader, None)).await;
    assert_eq!(
        result.unwrap().unwrap_err().exit_code,
        CliExitCode::InvalidArguments
    );
}

#[tokio::test]
async fn cancellation_wins_over_an_open_stdin_and_a_long_delay() {
    let (_writer, reader) = duplex(2);
    let signal = CancellationToken::new();
    let cancel = async {
        tokio::task::yield_now().await;
        signal.cancel();
    };
    let (_, read, delay) = tokio::join!(
        cancel,
        read_ticket_stdin(reader, Some(&signal)),
        abortable_delay(Duration::from_secs(60), Some(&signal))
    );
    assert_eq!(read.unwrap_err().exit_code, CliExitCode::Interrupted);
    assert!(delay.is_err());
    assert!(abortable_delay(Duration::ZERO, None).await.is_ok());
}
