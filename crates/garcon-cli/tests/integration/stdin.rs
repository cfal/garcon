use std::time::Duration;

use garcon_cli::{
    abortable_delay::abortable_delay,
    args::{
        executor::read_executor_connection_stdin,
        schedule_definition::read_schedule_definition_stdin, ticket_stdin::read_ticket_stdin,
    },
    errors::CliExitCode,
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
    let signal = CancellationToken::new();
    assert!(abortable_delay(Duration::ZERO, Some(&signal)).await.is_ok());
    assert!(!signal.is_cancelled());
}

#[tokio::test]
async fn schedule_stdin_is_bounded_strict_and_cancelable() {
    let (mut writer, reader) = duplex(2);
    let write = async {
        writer.write_all(b"\"\xc3").await.unwrap();
        writer.write_all(b"\xa9\"").await.unwrap();
        writer.shutdown().await.unwrap();
    };
    let (_, decoded) = tokio::join!(write, read_schedule_definition_stdin(reader, None));
    assert_eq!(decoded.unwrap(), "\"\u{e9}\"");
    let oversized = vec![b' '; 256 * 1024 + 1];
    for bytes in [b"\xff".as_slice(), oversized.as_slice()] {
        let error = read_schedule_definition_stdin(bytes, None)
            .await
            .unwrap_err();
        assert_eq!(error.exit_code, CliExitCode::InvalidArguments);
        assert!(error.message.contains("valid UTF-8"));
    }
    let (_writer, reader) = duplex(1);
    let signal = CancellationToken::new();
    let cancel = async {
        tokio::task::yield_now().await;
        signal.cancel();
    };
    let (_, result) = tokio::join!(
        cancel,
        read_schedule_definition_stdin(reader, Some(&signal))
    );
    assert_eq!(result.unwrap_err().exit_code, CliExitCode::Interrupted);
}

#[tokio::test]
async fn executor_credentials_accept_one_bounded_utf8_line() {
    let url = "wss://synthetic.invalid/executor#secret=synthetic";
    assert_eq!(
        read_executor_connection_stdin(url.as_bytes(), None)
            .await
            .unwrap(),
        url
    );
    for bytes in [b"\xff".as_slice(), vec![b' '; 5000].as_slice()] {
        let error = read_executor_connection_stdin(bytes, None)
            .await
            .unwrap_err();
        assert_eq!(error.exit_code, CliExitCode::InvalidArguments);
        assert!(error.message.contains("UTF-8") && error.message.contains("4096"));
    }
    let signal = CancellationToken::new();
    signal.cancel();
    assert_eq!(
        read_executor_connection_stdin(b"".as_slice(), Some(&signal))
            .await
            .unwrap_err()
            .exit_code,
        CliExitCode::Interrupted
    );
}
