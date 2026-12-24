use proptest::prelude::*;

use crate::noise_ws::errors::NoiseErrorCode;
use crate::noise_ws::options::{MAX_FRAME_BYTES, NoiseMessage};
use crate::noise_ws::records::{MessageAssembler, encoded_bytes, message_records, record_count};

const TAG_BYTES: usize = 16;
const WEB_SOCKET_HEADER_BYTES: usize = 14;
const FIRST_PAYLOAD_BYTES: usize = MAX_FRAME_BYTES - TAG_BYTES - 5;
const NEXT_PAYLOAD_BYTES: usize = MAX_FRAME_BYTES - TAG_BYTES - 1;

fn payload_length() -> impl Strategy<Value = usize> {
    prop_oneof![
        0..64_usize,
        (0..4_usize, -3..=3_isize).prop_map(|(records, offset)| {
            (FIRST_PAYLOAD_BYTES + records * NEXT_PAYLOAD_BYTES).saturating_add_signed(offset)
        }),
        0..4 * NEXT_PAYLOAD_BYTES,
    ]
}

fn payload(length: usize, seed: u8) -> Vec<u8> {
    (0..length)
        .map(|index| seed.wrapping_add((index % 251) as u8))
        .collect()
}

fn text(length: usize) -> String {
    let mut text = String::with_capacity(length);
    for character in ['a', '\u{e9}', '\u{20ac}', '\u{1f600}'].iter().cycle() {
        if text.len() + character.len_utf8() > length {
            break;
        }
        text.push(*character);
    }
    while text.len() < length {
        text.push('a');
    }
    text
}

fn generated_message(length: usize, seed: u8, as_text: bool) -> (Vec<u8>, NoiseMessage) {
    if as_text {
        let text = text(length);
        (text.clone().into_bytes(), NoiseMessage::Text(text))
    } else {
        let bytes = payload(length, seed);
        (bytes.clone(), NoiseMessage::Binary(bytes))
    }
}

fn feed_into(
    assembler: &mut MessageAssembler,
    records: &[Vec<u8>],
    max_bytes: usize,
) -> Vec<Result<Option<NoiseMessage>, NoiseErrorCode>> {
    records
        .iter()
        .map(|record| {
            assembler
                .receive(record, max_bytes)
                .map_err(|error| error.code)
        })
        .collect()
}

fn feed(
    records: &[Vec<u8>],
    max_bytes: usize,
) -> Vec<Result<Option<NoiseMessage>, NoiseErrorCode>> {
    feed_into(&mut MessageAssembler::default(), records, max_bytes)
}

fn check_split_and_reassembly(
    length: usize,
    seed: u8,
    as_text: bool,
    next_length: usize,
    next_as_text: bool,
) -> Result<(), TestCaseError> {
    let (bytes, message) = generated_message(length, seed, as_text);
    prop_assert_eq!(bytes.len(), length);
    let records: Vec<Vec<u8>> = message_records(&bytes, as_text).collect();
    prop_assert_eq!(records.len(), record_count(bytes.len()));
    prop_assert_eq!(&records[0][1..5], &(bytes.len() as u32).to_be_bytes()[..]);
    let (final_record, full_records) = records.split_last().unwrap();
    prop_assert!(
        full_records
            .iter()
            .all(|record| record.len() + TAG_BYTES == MAX_FRAME_BYTES)
    );
    prop_assert!(final_record.len() + TAG_BYTES <= MAX_FRAME_BYTES);
    let framed: usize = records
        .iter()
        .map(|record| record.len() + TAG_BYTES + WEB_SOCKET_HEADER_BYTES)
        .sum();
    prop_assert!(encoded_bytes(bytes.len()) >= framed);

    let (next_bytes, next_message) = generated_message(next_length, seed ^ 0x5a, next_as_text);
    let next_records: Vec<Vec<u8>> = message_records(&next_bytes, next_as_text).collect();
    let max_bytes = length.max(next_length);
    let mut assembler = MessageAssembler::default();
    for (records, message) in [(&records, message), (&next_records, next_message)] {
        let results = feed_into(&mut assembler, records, max_bytes);
        let (last, rest) = results.split_last().unwrap();
        prop_assert!(rest.iter().all(|result| *result == Ok(None)));
        prop_assert_eq!(last, &Ok(Some(message)));
        prop_assert!(!assembler.active());
    }
    Ok(())
}

fn check_refused_over_limit(length: usize, under: usize) -> Result<(), TestCaseError> {
    let bytes = payload(length, 0);
    let records: Vec<Vec<u8>> = message_records(&bytes, false).collect();
    let results = feed(&records[..1], length.saturating_sub(under));
    prop_assert_eq!(&results[0], &Err(NoiseErrorCode::MessageTooLarge));
    Ok(())
}

fn check_text_reassembly(length: usize, corrupt: Option<usize>) -> Result<(), TestCaseError> {
    let mut bytes = text(length).into_bytes();
    if let Some(at) = corrupt.filter(|_| length > 0) {
        bytes[at % length] = 0xff;
    }
    let records: Vec<Vec<u8>> = message_records(&bytes, true).collect();
    let results = feed(&records, length);
    let expected = match String::from_utf8(bytes) {
        Ok(text) => Ok(Some(NoiseMessage::Text(text))),
        Err(_) => Err(NoiseErrorCode::ProtocolError),
    };
    prop_assert_eq!(results.last().unwrap(), &expected);
    Ok(())
}

fn record_edges() -> Vec<usize> {
    let mut edges = vec![0, 1];
    for records in 0..4 {
        for offset in -1..=1_isize {
            edges.push(
                (FIRST_PAYLOAD_BYTES + records * NEXT_PAYLOAD_BYTES).saturating_add_signed(offset),
            );
        }
    }
    edges
}

#[derive(Clone, Debug)]
enum Tamper {
    Truncate { record: usize, bytes: usize },
    Extend { record: usize, bytes: usize },
    Kind { record: usize, kind: u8 },
    DropStart,
    RepeatStart,
}

fn tamper() -> impl Strategy<Value = Tamper> {
    let kind = any::<u8>().prop_filter("not a data record kind", |kind| !(16..=18).contains(kind));
    prop_oneof![
        (any::<usize>(), 1..8_usize).prop_map(|(record, bytes)| Tamper::Truncate { record, bytes }),
        (any::<usize>(), 1..8_usize).prop_map(|(record, bytes)| Tamper::Extend { record, bytes }),
        (any::<usize>(), kind).prop_map(|(record, kind)| Tamper::Kind { record, kind }),
        Just(Tamper::DropStart),
        Just(Tamper::RepeatStart),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn a_message_splits_into_counted_records_and_reassembles(
        length in payload_length(),
        seed in any::<u8>(),
        as_text in any::<bool>(),
        next_length in payload_length(),
        next_as_text in any::<bool>(),
    ) {
        check_split_and_reassembly(length, seed, as_text, next_length, next_as_text)?;
    }

    #[test]
    fn a_message_over_the_limit_is_refused_at_its_start(
        length in payload_length(),
        under in 1..=64_usize,
    ) {
        prop_assume!(length > 0);
        check_refused_over_limit(length, under)?;
    }

    #[test]
    fn text_records_reassemble_only_to_well_formed_utf8(
        length in prop_oneof![0..256_usize, payload_length()],
        corrupt in prop::option::of(prop_oneof![
            any::<prop::sample::Index>().prop_map(|index| index.index(usize::MAX)),
            (FIRST_PAYLOAD_BYTES - 2..=FIRST_PAYLOAD_BYTES + 1),
        ]),
    ) {
        check_text_reassembly(length, corrupt)?;
    }

    #[test]
    fn a_record_that_does_not_continue_the_message_is_refused(
        length in payload_length(),
        tamper in tamper(),
    ) {
        let bytes = payload(length, 7);
        let mut records: Vec<Vec<u8>> = message_records(&bytes, false).collect();
        let refused_at = match tamper {
            Tamper::Truncate { record, bytes } => {
                let record = record % records.len();
                let keep = records[record].len().saturating_sub(bytes);
                records[record].truncate(keep);
                record
            }
            Tamper::Extend { record, bytes } => {
                let record = record % records.len();
                records[record].extend(std::iter::repeat_n(0, bytes));
                record
            }
            Tamper::Kind { record, kind } => {
                let record = record % records.len();
                records[record][0] = kind;
                record
            }
            Tamper::DropStart => {
                prop_assume!(records.len() > 1);
                records.remove(0);
                0
            }
            Tamper::RepeatStart => {
                prop_assume!(records.len() > 1);
                records.insert(1, records[0].clone());
                1
            }
        };
        let results = feed(&records[..=refused_at], length);
        let (refused, accepted) = results.split_last().unwrap();
        prop_assert!(accepted.iter().all(|result| *result == Ok(None)));
        prop_assert_eq!(refused, &Err(NoiseErrorCode::ProtocolError));
    }
}

#[test]
fn messages_at_the_record_edges_split_and_reassemble() -> Result<(), TestCaseError> {
    for length in record_edges() {
        for as_text in [false, true] {
            check_split_and_reassembly(length, 0, as_text, 0, !as_text)?;
        }
    }
    Ok(())
}

#[test]
fn a_message_at_the_record_edges_one_byte_over_the_limit_is_refused() -> Result<(), TestCaseError> {
    record_edges()
        .into_iter()
        .filter(|&length| length > 0)
        .try_for_each(|length| check_refused_over_limit(length, 1))
}

#[test]
fn text_corrupted_beside_the_first_record_edge_is_refused() -> Result<(), TestCaseError> {
    let length = FIRST_PAYLOAD_BYTES + NEXT_PAYLOAD_BYTES;
    (FIRST_PAYLOAD_BYTES - 2..=FIRST_PAYLOAD_BYTES + 1)
        .try_for_each(|at| check_text_reassembly(length, Some(at)))
}
