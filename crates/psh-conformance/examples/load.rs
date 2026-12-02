//! Load test: many accounts writing at once, through the published SDK.
//!
//! ```sh
//! cargo run --release -p psh-conformance --example load -- \
//!     --users 16 --folders 10 --files 50 --size 65536
//! ```
//!
//! Starts an in-process server (SQLite in a temporary directory, or a new
//! PostgreSQL database when `PSH_TEST_POSTGRES_URL` is set), provisions the
//! accounts, signs each in, then lets every account create folders, upload
//! files into them, list them and download one file, all concurrently.
//! Prints latency percentiles per operation and overall throughput. Run in
//! release mode: debug builds measure the client's crypto, not the server.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use proton_drive_rs::ProtonDriveClient;
use psh_conformance::Instance;
use psh_server::config::Config;

const PASSWORD: &str = "load test password";

#[derive(Debug, Clone, Copy)]
struct Options {
    users: usize,
    folders: usize,
    files: usize,
    size: usize,
}

impl Options {
    fn parse() -> Self {
        let mut options = Self {
            users: 8,
            folders: 5,
            files: 20,
            size: 64 << 10,
        };
        let mut args = std::env::args().skip(1);
        while let Some(flag) = args.next() {
            let mut value = || -> usize {
                args.next()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or_else(|| panic!("{flag} needs a number"))
            };
            match flag.as_str() {
                "--users" => options.users = value(),
                "--folders" => options.folders = value(),
                "--files" => options.files = value(),
                "--size" => options.size = value(),
                other => panic!("unknown option {other}; see the example's doc comment"),
            }
        }
        options
    }
}

/// Latencies per operation.
#[derive(Debug, Default)]
struct Samples(Mutex<BTreeMap<&'static str, Vec<Duration>>>);

impl Samples {
    async fn time<T, E: std::fmt::Display>(
        &self,
        operation: &'static str,
        work: impl Future<Output = Result<T, E>>,
    ) -> Option<T> {
        let start = Instant::now();
        let result = work.await;
        let elapsed = start.elapsed();
        let name = if result.is_ok() { operation } else { "errors" };
        self.0
            .lock()
            .unwrap()
            .entry(name)
            .or_default()
            .push(elapsed);
        match result {
            Ok(value) => Some(value),
            Err(error) => {
                eprintln!("{operation}: {error}");
                None
            }
        }
    }

    fn report(&self, wall: Duration) {
        let samples = self.0.lock().unwrap();
        println!(
            "{:<14} {:>7} {:>9} {:>9} {:>9} {:>9}",
            "operation", "count", "p50 ms", "p95 ms", "p99 ms", "max ms"
        );
        let mut total = 0;
        for (name, durations) in samples.iter() {
            let mut sorted = durations.clone();
            sorted.sort();
            let at = |q: f64| {
                let index = ((sorted.len() as f64 - 1.0) * q).round() as usize;
                sorted[index].as_secs_f64() * 1000.0
            };
            println!(
                "{name:<14} {:>7} {:>9.1} {:>9.1} {:>9.1} {:>9.1}",
                sorted.len(),
                at(0.5),
                at(0.95),
                at(0.99),
                at(1.0)
            );
            if *name != "errors" {
                total += sorted.len();
            }
        }
        println!(
            "{total} operations in {:.1} s: {:.1} per second",
            wall.as_secs_f64(),
            total as f64 / wall.as_secs_f64()
        );
    }
}

fn content(len: usize, seed: u64) -> Vec<u8> {
    let mut state = seed | 1;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state as u8
        })
        .collect()
}

async fn workload(drive: ProtonDriveClient, user: usize, options: Options, samples: Arc<Samples>) {
    let Some(root) = samples
        .time("root", drive.get_my_files_folder())
        .await
        .map(|node| node.uid)
    else {
        return;
    };
    for f in 0..options.folders {
        let Some(folder) = samples
            .time(
                "create_folder",
                drive.create_folder(&root, &format!("folder {f}"), None),
            )
            .await
        else {
            continue;
        };
        let mut last = None;
        for n in 0..options.files {
            let data = content(options.size, (user * 1_000_000 + f * 1_000 + n) as u64);
            last = samples
                .time(
                    "upload",
                    drive.upload_file(
                        &folder,
                        &format!("file {n}.bin"),
                        "application/octet-stream",
                        &data,
                    ),
                )
                .await
                .or(last);
        }
        samples
            .time("list", drive.enumerate_folder_children_node_uids(&folder))
            .await;
        if let Some(file) = last {
            samples.time("download", drive.download_file(&file)).await;
        }
    }
}

fn main() {
    let options = Options::parse();
    // SDK futures are deep; give workers room, as the apps do.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .thread_stack_size(16 << 20)
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(run(options));
}

async fn run(options: Options) {
    let mut config = Config::default();
    // One client address signs every account in.
    config.auth.throttle = false;
    let instance = Arc::new(Instance::start_with(config).await);
    eprintln!(
        "{} users × {} folders × {} files of {} bytes, against {}",
        options.users,
        options.folders,
        options.files,
        options.size,
        instance.running.base_url()
    );

    let mut drives = Vec::with_capacity(options.users);
    for user in 0..options.users {
        let name = format!("load{user}");
        instance.create_user(&name, PASSWORD).await;
        drives.push(instance.drive(&name, PASSWORD).await);
    }

    let samples = Arc::new(Samples::default());
    let start = Instant::now();
    let tasks: Vec<_> = drives
        .into_iter()
        .enumerate()
        .map(|(user, drive)| tokio::spawn(workload(drive, user, options, samples.clone())))
        .collect();
    for task in tasks {
        task.await.expect("workload task");
    }
    samples.report(start.elapsed());
}
