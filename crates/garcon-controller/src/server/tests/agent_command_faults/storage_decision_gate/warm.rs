use futures::future::join_all;
use garcon_ledger::storage_gate::{ROW_PREFIX, WorkingSet, working_set};
use rusqlite::{Connection, OpenFlags};

use super::{
    wire::{check_frame, row_content, verify_rows},
    *,
};

const ROUNDS: usize = 3;
const WARMUP: usize = 16;
const READS: usize = 1000;
const PAGED_CHAT: &str = "1111111111111113";

pub(super) async fn idle(gate: &Gate<'_>, view: &str) -> WorkingSet {
    let before = gate.fixture_ordinal(HEALTHY_CHAT).await;
    let client = gate.client.clone();
    let view = view.to_owned();
    on_driver(async move {
        for i in 0..WARMUP {
            let id = format!("idle-prelude-{i}");
            let ordinal = timeout(SOCKET_TIMEOUT, client.append(HEALTHY_CHAT, &view, &id))
                .await
                .expect("idle warm-up append timed out");
            assert_eq!(ordinal, before + i as u64 + 1);
        }
        working_set().unwrap()
    })
    .await
}

pub(super) async fn run(gate: &Gate<'_>, mut save: impl FnMut(Value)) -> (Value, Vec<WorkingSet>) {
    let mut loaded = Vec::new();
    for (group, (peers, samples)) in [(1, 2000), (8, 2000), (64, 1000)].into_iter().enumerate() {
        for round in 0..ROUNDS {
            let chat = format!(
                "{:016}",
                1_111_111_111_130_000_u64 + SEED + (group * ROUNDS + round) as u64
            );
            let view = gate.seed(&chat).await.as_str().to_owned();
            let (evidence, memory) = on_driver(
                Cell {
                    client: gate.client.clone(),
                    chat: chat.clone(),
                    view,
                    db: gate.database(&chat),
                    peers,
                    round,
                    samples,
                    recorder: gate.recorder,
                }
                .measure(),
            )
            .await;
            save(evidence);
            loaded.extend(memory);
            gate.close_fixture_writer(&chat).await;
            eprintln!(
                "storage gate: {peers} sockets, warm round {} complete",
                round + 1
            );
        }
    }
    let view = gate.seed(PAGED_CHAT).await.as_str().to_owned();
    let read = on_driver(measure_pages(gate.client.clone(), view)).await;
    (read, loaded)
}

struct Cell {
    client: Client,
    chat: String,
    view: String,
    db: PathBuf,
    peers: usize,
    round: usize,
    samples: usize,
    recorder: &'static Recorder,
}

impl Cell {
    async fn measure(self) -> (Value, Option<WorkingSet>) {
        let Self {
            client,
            chat,
            view,
            db,
            peers,
            round,
            samples,
            recorder,
        } = self;
        let mut ordinal = 1;
        let mut sockets = timeout(
            SOCKET_TIMEOUT,
            join_all((0..peers).map(|_| client.subscribe(&chat, &view, ordinal))),
        )
        .await
        .expect("warm subscribers did not acknowledge the fresh view");
        let mut observed = Vec::with_capacity(samples);
        let mut rows = Vec::with_capacity(samples);
        for i in 0..WARMUP + samples {
            ordinal += 1;
            let id = if i < WARMUP {
                format!("prelude-{peers}-{round}-{i}")
            } else {
                format!("{ROW_PREFIX}warm-{peers}-{round}-{i}")
            };
            let expected = row_content(&id);
            let received = join_all(sockets.iter_mut().map(|socket| async {
                let event = loop {
                    let event = socket.next_matching(&["chat-messages"]).await;
                    if event["chatId"] == chat {
                        break event;
                    }
                };
                let at = Instant::now();
                assert_eq!(check_frame(&event, &chat, &view, ordinal), expected);
                at
            }));
            let (reply, arrived) = timeout(SOCKET_TIMEOUT, async {
                tokio::join!(client.append(&chat, &view, &id), received)
            })
            .await
            .unwrap_or_else(|_| {
                panic!("warm row {ordinal} did not reach the reply and all {peers} sockets")
            });
            assert_eq!(reply, ordinal);
            if i >= WARMUP {
                observed.push(arrived.into_iter().max().unwrap());
                rows.push((ordinal, id));
            }
        }
        let memory = (peers == 64).then(|| working_set().unwrap());
        let sqlite = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        verify_rows(&sqlite, &view, &rows);
        let mut stamps = recorder.take_rows();
        let mut timing = Vec::with_capacity(samples);
        for ((_, id), last) in rows.into_iter().zip(observed) {
            let row = stamps
                .remove(&id)
                .unwrap_or_else(|| panic!("no timing stamps for {id}"));
            let (admit, commit, register) = (
                row.admission.unwrap(),
                row.commit.unwrap(),
                row.registration.unwrap(),
            );
            assert!(
                admit <= commit && commit <= register && register <= last,
                "out of order stamps for {id}"
            );
            timing.push([
                elapsed_us(commit - admit),
                elapsed_us(register - commit),
                elapsed_us(last - register),
                elapsed_us(last - admit),
            ]);
        }
        assert!(
            stamps.is_empty(),
            "unexpected timing receipts in warm round"
        );
        (
            json!({
                "sockets": peers, "round": round + 1, "rows": samples,
                "socketDeliveries": peers * samples,
                "columns": ["admissionToCommitUs", "commitToQ1Us", "q1ToLastSocketUs", "endToEndUs"],
                "summary": {
                    "admissionToCommit": summary(timing.iter().map(|row| Some(row[0]))),
                    "commitToQ1": summary(timing.iter().map(|row| Some(row[1]))),
                    "q1ToLastSocket": summary(timing.iter().map(|row| Some(row[2]))),
                    "endToEnd": summary(timing.iter().map(|row| Some(row[3]))),
                },
                "samplesUs": timing,
            }),
            memory,
        )
    }
}

async fn measure_pages(client: Client, view: String) -> Value {
    for i in 0..256 {
        let id = format!("page-setup-{i}");
        let ordinal = timeout(SOCKET_TIMEOUT, client.append(PAGED_CHAT, &view, &id))
            .await
            .expect("warm paged-read fixture append timed out");
        assert_eq!(ordinal, i + 2);
    }
    let route = format!(
        "chats/messages?chatId={PAGED_CHAT}&transcriptViewId={view}&beforeOrdinal=157&limit=50"
    );
    let mut reads = Vec::with_capacity(READS);
    for i in 0..WARMUP + READS {
        let start = Instant::now();
        let page = timeout(SOCKET_TIMEOUT, client.request("GET", &route, Value::Null))
            .await
            .expect("warm page timed out");
        let stop = Instant::now();
        assert_eq!(page["transcriptViewId"], view);
        assert_eq!(page["pageNewestOrdinal"], 156);
        assert_eq!(page["lastOrdinal"], 257);
        assert_eq!(page["messages"].as_array().unwrap().len(), 50);
        if i >= WARMUP {
            reads.push(Some(elapsed_us(stop - start)));
        }
    }
    json!({"limit": 50, "summary": summary(reads.iter().copied()), "samplesUs": reads})
}
