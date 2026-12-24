use super::*;

fn row<'a>(payload_json: &'a str) -> BlockRowRef<'a> {
    BlockRowRef {
        kind: "notice",
        at: "2026-01-01T00:00:00.000Z",
        client_message_id: None,
        payload_json,
    }
}

fn seal(start_ordinal: u64, rows: &[BlockRowRef<'_>]) -> SealedBlock {
    BlockEncoder::new()
        .unwrap()
        .seal(start_ordinal, rows)
        .unwrap()
}

fn reopen(block: &SealedBlock) -> Vec<BlockRow> {
    BlockDecoder::default()
        .open(block.extent, &block.payload_zstd)
        .unwrap()
}

fn owned(rows: &[BlockRowRef<'_>]) -> Vec<BlockRow> {
    rows.iter()
        .map(|row| BlockRow {
            kind: row.kind.into(),
            at: row.at.into(),
            client_message_id: row.client_message_id.map(str::to_owned),
            payload_json: row.payload_json.into(),
        })
        .collect()
}

type ErrorCheck = fn(&BlockError) -> bool;

fn layout(version: u8, count: u32, fields: &[&[u8]]) -> Vec<u8> {
    let mut raw = vec![version];
    raw.extend_from_slice(&count.to_le_bytes());
    for field in fields {
        raw.extend_from_slice(field);
    }
    raw
}

fn text_field(text: &[u8]) -> Vec<u8> {
    let mut field = (text.len() as u32).to_le_bytes().to_vec();
    field.extend_from_slice(text);
    field
}

fn compressed(raw: &[u8], start_ordinal: u64, end_ordinal: u64) -> (BlockExtent, Vec<u8>) {
    (
        BlockExtent {
            start_ordinal,
            end_ordinal,
            raw_bytes: raw.len() as u64,
        },
        zstd::bulk::compress(raw, 3).unwrap(),
    )
}

#[test]
fn refuses_an_empty_block() {
    assert!(matches!(
        BlockEncoder::new().unwrap().seal(1, &[]),
        Err(BlockError::Empty)
    ));
}

#[test]
fn single_rows_round_trip_with_and_without_identity() {
    for client_message_id in [None, Some("client-1"), Some("")] {
        let rows = [BlockRowRef {
            kind: "user-input",
            at: "2026-01-01T00:00:00.000Z",
            client_message_id,
            payload_json: r#"{"providerMeta":null,"value":{}}"#,
        }];
        let block = seal(7, &rows);
        assert_eq!(block.extent.start_ordinal, 7);
        assert_eq!(block.extent.end_ordinal, 7);
        assert_eq!(block.max_row_bytes, rows[0].payload_json.len() as u64);
        assert_eq!(reopen(&block), owned(&rows));
    }
}

#[test]
fn full_blocks_round_trip_and_one_more_row_is_over_budget() {
    let payloads: Vec<String> = (0..=BLOCK_MAX_ROWS)
        .map(|index| format!(r#"{{"providerMeta":null,"value":{{"index":{index}}}}}"#))
        .collect();
    let rows: Vec<_> = payloads.iter().map(|payload| row(payload)).collect();
    let block = seal(1, &rows[..BLOCK_MAX_ROWS]);
    assert_eq!(block.extent.end_ordinal, BLOCK_MAX_ROWS as u64);
    assert_eq!(reopen(&block), owned(&rows[..BLOCK_MAX_ROWS]));
    assert!(matches!(
        BlockEncoder::new().unwrap().seal(1, &rows),
        Err(BlockError::OverBudget)
    ));
}

#[test]
fn an_oversized_row_seals_alone_but_never_with_another_row() {
    let large = format!(
        r#"{{"providerMeta":null,"value":{{"text":"{}"}}}}"#,
        "x".repeat(BLOCK_MAX_PAYLOAD_BYTES * 2)
    );
    let block = seal(3, &[row(&large)]);
    assert_eq!(block.max_row_bytes, large.len() as u64);
    assert!(block.extent.raw_bytes > BLOCK_MAX_PAYLOAD_BYTES as u64);
    assert_eq!(reopen(&block), owned(&[row(&large)]));
    assert!(matches!(
        BlockEncoder::new()
            .unwrap()
            .seal(3, &[row(&large), row("{}")]),
        Err(BlockError::OverBudget)
    ));
    let framing = row("").encoded_bytes();
    let half = "y".repeat(BLOCK_MAX_PAYLOAD_BYTES / 2 - framing);
    let pair = seal(1, &[row(&half), row(&half)]);
    assert_eq!(pair.extent.raw_bytes, 5 + BLOCK_MAX_PAYLOAD_BYTES as u64);
    assert_eq!(reopen(&pair).len(), 2);
    let over = "y".repeat(BLOCK_MAX_PAYLOAD_BYTES / 2 - framing + 1);
    assert!(matches!(
        BlockEncoder::new()
            .unwrap()
            .seal(1, &[row(&half), row(&over)]),
        Err(BlockError::OverBudget)
    ));
}

#[test]
fn the_budget_counts_each_row_with_its_identity_and_framing() {
    let identity = "i".repeat(16 * 1024);
    let tagged = BlockRowRef {
        client_message_id: Some(&identity),
        ..row("{}")
    };
    assert_eq!(
        tagged.encoded_bytes(),
        4 + tagged.kind.len() + 4 + tagged.at.len() + 1 + 4 + identity.len() + 4 + 2
    );
    let fitting = BLOCK_MAX_PAYLOAD_BYTES / tagged.encoded_bytes();
    let plan = plan_blocks(&vec![tagged.encoded_bytes(); fitting + 1]);
    assert_eq!((plan.block_rows, plan.tail_rows), (vec![fitting], 1));
    let group = vec![tagged; fitting];
    assert_eq!(reopen(&seal(1, &group)).len(), fitting);
    assert!(matches!(
        BlockEncoder::new()
            .unwrap()
            .seal(1, &vec![tagged; fitting + 1]),
        Err(BlockError::OverBudget)
    ));
}

#[test]
fn a_recorded_size_no_valid_block_can_have_is_refused_before_decompressing() {
    let rows = [row("{}"), row("{}")];
    let block = seal(1, &rows);
    let inflated = BlockExtent {
        raw_bytes: 5 + BLOCK_MAX_PAYLOAD_BYTES as u64 + 1,
        ..block.extent
    };
    assert!(matches!(
        BlockDecoder::default().open(inflated, &block.payload_zstd),
        Err(BlockError::RawSizeOutOfBounds { rows: 2, .. })
    ));
    let single = seal(1, &rows[..1]);
    let inflated = BlockExtent {
        raw_bytes: 5 + 1_000_000_000 + 1,
        ..single.extent
    };
    assert!(matches!(
        BlockDecoder::default().open(inflated, &single.payload_zstd),
        Err(BlockError::RawSizeOutOfBounds { rows: 1, .. })
    ));

    let mut context = zstd::zstd_safe::CCtx::create();
    context
        .set_parameter(zstd::zstd_safe::CParameter::ContentSizeFlag(false))
        .unwrap();
    let raw = layout(
        BLOCK_LAYOUT_VERSION,
        1,
        &[
            &text_field(b"notice"),
            &text_field(b"2026-01-01T00:00:00.000Z"),
            &[ABSENT],
            &text_field(b"{}"),
        ],
    );
    let mut unsized_frame = Vec::with_capacity(zstd::zstd_safe::compress_bound(raw.len()));
    context.compress2(&mut unsized_frame, &raw).unwrap();
    let recorded = BlockExtent {
        start_ordinal: 1,
        end_ordinal: 1,
        raw_bytes: 512 * 1024 * 1024,
    };
    assert!(matches!(
        BlockDecoder::default().open(recorded, &unsized_frame),
        Err(BlockError::MissingContentSize)
    ));
    let exact = BlockExtent {
        raw_bytes: raw.len() as u64,
        ..recorded
    };
    assert!(matches!(
        BlockDecoder::default().open(exact, &unsized_frame),
        Err(BlockError::MissingContentSize)
    ));
}

#[test]
fn text_round_trips_byte_for_byte() {
    let astral = "\u{1f642}\u{10ffff}\u{1d11e}";
    let payloads = [
        r#"{"providerMeta":null,"value":{"n":1e+21,"m":1.5,"z":0,"x":-1e-7}}"#.to_owned(),
        format!(r#"{{"providerMeta":{{"k":"{astral}"}},"value":{{"t":"é漢字"}}}}"#),
        format!(r#"{{"providerMeta":null,"value":"{astral} \\ud83d\\ude42 \\u0000"}}"#),
        "\u{feff}\u{a0}\u{212a}\u{131}".to_owned(),
    ];
    let rows: Vec<_> = payloads
        .iter()
        .map(|payload| BlockRowRef {
            kind: "provider-row",
            at: "2026-01-01T00:00:00.000Z",
            client_message_id: Some(astral),
            payload_json: payload,
        })
        .collect();
    let reopened = reopen(&seal(11, &rows));
    assert_eq!(reopened, owned(&rows));
    for (decoded, original) in reopened.iter().zip(&payloads) {
        assert_eq!(decoded.payload_json.as_bytes(), original.as_bytes());
    }
}

#[test]
fn the_deepest_stored_payload_round_trips() {
    let depth = garcon_js::json::MAX_JSON_DEPTH - 2;
    let payload = format!(
        r#"{{"providerMeta":null,"value":{}{}}}"#,
        "[".repeat(depth),
        "]".repeat(depth)
    );
    garcon_js::json::check_depth(payload.as_bytes()).unwrap();
    let reopened = reopen(&seal(1, &[row(&payload)]));
    assert_eq!(reopened[0].payload_json, payload);
    garcon_js::json::check_depth(reopened[0].payload_json.as_bytes()).unwrap();
}

#[test]
fn block_decoders_keep_independent_lazy_contexts_and_recover_after_a_bad_frame() {
    let first = BlockDecoder::default();
    let second = BlockDecoder::default();
    let block = seal(1, &[row("1")]);
    let next = seal(2, &[row("2")]);
    assert!(matches!(
        first.open(block.extent, &[]),
        Err(BlockError::MissingContentSize)
    ));
    assert!(first.decompressor.take().is_none());
    assert_eq!(
        first.open(block.extent, &block.payload_zstd).unwrap(),
        owned(&[row("1")])
    );
    assert!(
        second.decompressor.take().is_none(),
        "a new reader inherited another decoder"
    );
    let truncated = &block.payload_zstd[..block.payload_zstd.len() - 1];
    assert!(matches!(
        first.open(block.extent, truncated),
        Err(BlockError::Decompression(_))
    ));
    let cached = first.decompressor.take();
    assert!(cached.is_some(), "a failed decode discarded the context");
    first.decompressor.set(cached);
    assert_eq!(
        second.open(block.extent, &block.payload_zstd).unwrap(),
        owned(&[row("1")])
    );
    assert_eq!(
        first.open(next.extent, &next.payload_zstd).unwrap(),
        owned(&[row("2")])
    );
    assert!(
        first.decompressor.take().is_some(),
        "the first reader lost its decoder"
    );
    assert!(
        second.decompressor.take().is_some(),
        "the second reader lost its decoder"
    );
}

#[test]
fn a_damaged_frame_is_a_typed_error() {
    let rows = [row(r#"{"providerMeta":null,"value":{"text":"synthetic"}}"#)];
    let block = seal(1, &rows);

    let mut flipped = block.payload_zstd.clone();
    let middle = flipped.len() / 2;
    flipped[middle] ^= 0xff;
    assert!(
        BlockDecoder::default()
            .open(block.extent, &flipped)
            .is_err()
    );

    let truncated = &block.payload_zstd[..block.payload_zstd.len() - 1];
    assert!(matches!(
        BlockDecoder::default().open(block.extent, truncated),
        Err(BlockError::Decompression(_))
    ));
    assert!(matches!(
        BlockDecoder::default().open(block.extent, &[]),
        Err(BlockError::MissingContentSize)
    ));

    let smaller = BlockExtent {
        raw_bytes: block.extent.raw_bytes - 1,
        ..block.extent
    };
    assert!(matches!(
        BlockDecoder::default().open(smaller, &block.payload_zstd),
        Err(BlockError::SizeMismatch { .. })
    ));
    let larger = BlockExtent {
        raw_bytes: block.extent.raw_bytes + 1,
        ..block.extent
    };
    assert!(matches!(
        BlockDecoder::default().open(larger, &block.payload_zstd),
        Err(BlockError::SizeMismatch { .. })
    ));
    let empty = BlockExtent {
        raw_bytes: 0,
        ..block.extent
    };
    assert!(matches!(
        BlockDecoder::default().open(empty, &block.payload_zstd),
        Err(BlockError::SizeMismatch { .. })
    ));
}

#[test]
fn a_range_that_disagrees_with_the_rows_is_a_typed_error() {
    let rows = [row("{}"), row("{}")];
    let block = seal(5, &rows);
    let shorter = BlockExtent {
        end_ordinal: 5,
        ..block.extent
    };
    assert!(matches!(
        BlockDecoder::default().open(shorter, &block.payload_zstd),
        Err(BlockError::RowCountMismatch {
            expected: 1,
            actual: 2
        })
    ));
    for (start_ordinal, end_ordinal) in [(6, 5), (0, 1), (1, BLOCK_MAX_ROWS as u64 + 1)] {
        let extent = BlockExtent {
            start_ordinal,
            end_ordinal,
            ..block.extent
        };
        assert!(matches!(
            BlockDecoder::default().open(extent, &block.payload_zstd),
            Err(BlockError::InvalidRange)
        ));
    }
    assert!(matches!(
        BlockEncoder::new().unwrap().seal(0, &rows),
        Err(BlockError::InvalidRange)
    ));
    assert!(matches!(
        BlockEncoder::new().unwrap().seal(u64::MAX, &rows),
        Err(BlockError::InvalidRange)
    ));
}

#[test]
fn a_malformed_layout_is_a_typed_error() {
    let kind = text_field(b"notice");
    let at = text_field(b"2026-01-01T00:00:00.000Z");
    let payload = text_field(b"{}");
    let valid = layout(BLOCK_LAYOUT_VERSION, 1, &[&kind, &at, &[ABSENT], &payload]);
    let (extent, frame) = compressed(&valid, 1, 1);
    assert_eq!(
        BlockDecoder::default().open(extent, &frame).unwrap().len(),
        1
    );

    let cases: [(Vec<u8>, ErrorCheck); 6] = [
        (layout(2, 1, &[&kind, &at, &[ABSENT], &payload]), |error| {
            matches!(error, BlockError::UnsupportedVersion(2))
        }),
        (
            layout(BLOCK_LAYOUT_VERSION, 1, &[&kind, &at, &[7], &payload]),
            |error| matches!(error, BlockError::InvalidMarker),
        ),
        (
            layout(
                BLOCK_LAYOUT_VERSION,
                1,
                &[&kind, &at, &[ABSENT], &payload, &[0]],
            ),
            |error| matches!(error, BlockError::TrailingBytes),
        ),
        (
            layout(BLOCK_LAYOUT_VERSION, 1, &[&kind, &at, &[ABSENT]]),
            |error| matches!(error, BlockError::Truncated),
        ),
        (
            layout(
                BLOCK_LAYOUT_VERSION,
                1,
                &[&kind, &at, &[ABSENT], &text_field(&[0xff, 0xfe])],
            ),
            |error| matches!(error, BlockError::InvalidUtf8),
        ),
        (
            layout(
                BLOCK_LAYOUT_VERSION,
                1,
                &[&kind, &at, &[ABSENT], &[0xff; 4]],
            ),
            |error| matches!(error, BlockError::Truncated),
        ),
    ];
    for (raw, expected) in cases {
        let (extent, frame) = compressed(&raw, 1, 1);
        let error = BlockDecoder::default().open(extent, &frame).unwrap_err();
        assert!(expected(&error), "{error}");
    }
}

#[test]
fn plans_complete_blocks_and_leaves_a_short_tail() {
    let small = |count| vec![100; count];
    let cases = [
        (vec![], vec![], 0),
        (small(63), vec![], 63),
        (small(64), vec![64], 0),
        (small(130), vec![64, 64], 2),
        (vec![300 * 1024, 300 * 1024, 10], vec![1], 2),
        (vec![600 * 1024], vec![1], 0),
        (vec![600 * 1024, 10], vec![1], 1),
        (vec![10, 600 * 1024, 10], vec![1, 1], 1),
        (
            vec![BLOCK_MAX_PAYLOAD_BYTES / 2, BLOCK_MAX_PAYLOAD_BYTES / 2],
            vec![2],
            0,
        ),
    ];
    for (sizes, block_rows, tail_rows) in cases {
        let plan = plan_blocks(&sizes);
        assert_eq!(plan.block_rows, block_rows, "{sizes:?}");
        assert_eq!(plan.tail_rows, tail_rows, "{sizes:?}");
        assert_eq!(
            plan.block_rows.iter().sum::<usize>() + plan.tail_rows,
            sizes.len()
        );
    }
}

#[test]
fn every_planned_block_seals() {
    let payloads: Vec<String> = [10, 400 * 1024, 200 * 1024, 5, 700 * 1024, 1, 2]
        .iter()
        .map(|&size| "z".repeat(size))
        .collect();
    let sizes: Vec<usize> = payloads
        .iter()
        .map(|payload| row(payload).encoded_bytes())
        .collect();
    let plan = plan_blocks(&sizes);
    let mut encoder = BlockEncoder::new().unwrap();
    let mut start = 0;
    for rows in plan.block_rows {
        let group: Vec<_> = payloads[start..start + rows]
            .iter()
            .map(|payload| row(payload))
            .collect();
        let block = encoder.seal(start as u64 + 1, &group).unwrap();
        assert_eq!(reopen(&block), owned(&group));
        start += rows;
    }
    assert_eq!(start + plan.tail_rows, payloads.len());
}

#[test]
fn a_row_kind_longer_than_any_kind_is_refused_before_allocating_it() {
    let declared: u32 = 400 * 1024 * 1024;
    let mut layout = vec![BLOCK_LAYOUT_VERSION];
    layout.extend_from_slice(&1_u32.to_le_bytes());
    layout.extend_from_slice(&declared.to_le_bytes());
    layout.extend_from_slice(b"notice");
    let raw_bytes: u64 = 500_000_000;
    let mut frame = 0xFD2F_B528_u32.to_le_bytes().to_vec();
    frame.push(0xC0);
    frame.push(10 << 3);
    frame.extend_from_slice(&raw_bytes.to_le_bytes());
    let block_header = (layout.len() as u32) << 3;
    frame.extend_from_slice(&block_header.to_le_bytes()[..3]);
    frame.extend_from_slice(&layout);
    let extent = BlockExtent {
        start_ordinal: 1,
        end_ordinal: 1,
        raw_bytes,
    };
    let peeked = open_block_kind_from(extent, frame.as_slice());
    assert!(
        matches!(peeked, Err(BlockError::KindTooLong(length)) if length == declared as usize),
        "{peeked:?}"
    );
    let long_kind = "k".repeat(1025);
    assert!(matches!(
        BlockEncoder::new().unwrap().seal(
            1,
            &[BlockRowRef {
                kind: &long_kind,
                ..row("{}")
            }]
        ),
        Err(BlockError::KindTooLong(1025))
    ));
    let block = seal(1, &[row("{}")]);
    assert_eq!(
        open_block_kind_from(block.extent, block.payload_zstd.as_slice()).unwrap(),
        "notice"
    );
}

#[test]
fn a_kind_peek_reads_no_more_than_one_zstd_block_of_input() {
    let raw = layout(
        BLOCK_LAYOUT_VERSION,
        1,
        &[
            &text_field(b"notice"),
            &text_field(b"2026-01-01T00:00:00.000Z"),
            &[ABSENT],
            &text_field(b"{}"),
        ],
    );
    let frame = |empty_blocks: usize| {
        let mut frame = 0xFD2F_B528_u32.to_le_bytes().to_vec();
        frame.push(0xC0);
        frame.push(10 << 3);
        frame.extend_from_slice(&(raw.len() as u64).to_le_bytes());
        for _ in 0..empty_blocks {
            frame.extend_from_slice(&[0, 0, 0]);
        }
        let last_block = ((raw.len() as u32) << 3) | 1;
        frame.extend_from_slice(&last_block.to_le_bytes()[..3]);
        frame.extend_from_slice(&raw);
        frame
    };
    let extent = BlockExtent {
        start_ordinal: 1,
        end_ordinal: 1,
        raw_bytes: raw.len() as u64,
    };
    assert_eq!(
        open_block_kind_from(extent, frame(1).as_slice()).unwrap(),
        "notice"
    );
    let padded = frame(60_000);
    assert!(padded.len() > 128 * 1024);
    assert!(BlockDecoder::default().open(extent, &padded).is_ok());
    assert!(open_block_kind_from(extent, padded.as_slice()).is_err());
}

#[test]
fn a_kind_peek_preserves_input_failures_before_and_after_the_frame_header() {
    struct FailsRead;

    impl io::Read for FailsRead {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "synthetic input failure",
            ))
        }
    }

    let row = BlockRowRef {
        kind: "a synthetic row kind that does not fit in the frame header",
        at: "2030-01-01T00:00:00.000Z",
        client_message_id: None,
        payload_json: "{}",
    };
    let block = seal(1, &[row]);
    for length in [0, FRAME_HEADER_MAX_BYTES] {
        let prefix = &block.payload_zstd[..length];
        let input = io::Read::chain(prefix, FailsRead);
        let error = open_block_kind_from(block.extent, input).unwrap_err();
        assert!(matches!(
            error,
            BlockError::Read(cause)
                if cause.kind() == io::ErrorKind::UnexpectedEof
                    && cause.to_string() == "synthetic input failure"
        ));
    }
}
