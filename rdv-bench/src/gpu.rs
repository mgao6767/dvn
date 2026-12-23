//! Hashing alone, on the device and on the CPU. Commit timings come from `run` and `scan`.
use super::{BLOCK, Config, Result, next_word};
use serde_json::json;
use std::time::Instant;

const MESSAGE: usize = BLOCK + 14;

pub(super) fn run(c: &Config) -> Result<()> {
    for mib in [8, 32, 64, 128, 256] {
        let capacity = mib << 20;
        let stride = rdv_cuda::padded(MESSAGE);
        let messages: Vec<_> = (0..capacity / stride)
            .map(|n| (n * stride, MESSAGE))
            .collect();
        let bytes = messages.len() * BLOCK;
        let clock = Instant::now();
        let mut gpu = rdv_cuda::Hasher::open(2, capacity, messages.len())?;
        let open_ms = clock.elapsed().as_secs_f64() * 1000.;
        let mut state = c.seed;
        for slot in 0..2 {
            let staging = gpu.staging(slot);
            for word in staging.as_chunks_mut::<8>().0 {
                *word = next_word(&mut state).to_le_bytes();
            }
            for &(start, len) in &messages {
                staging[start + len..start + stride].fill(0);
            }
        }
        let rate = |ms: f64| bytes as f64 / (1u64 << 30) as f64 / (ms / 1000.);
        let median = |mut v: Vec<f64>| {
            v.sort_by(f64::total_cmp);
            v[v.len() / 2]
        };
        let mut expected = Vec::new();
        let mut cpu = Vec::new();
        for threads in [1, 8] {
            let times = (0..c.runs)
                .map(|_| {
                    let clock = Instant::now();
                    let data = gpu.messages(0);
                    let parts: Vec<_> = messages.chunks(messages.len().div_ceil(threads)).collect();
                    expected = std::thread::scope(|scope| {
                        let workers: Vec<_> = parts
                            .iter()
                            .map(|part| {
                                scope.spawn(|| {
                                    part.iter()
                                        .map(|&(at, len)| {
                                            *blake3::hash(&data[at..at + len]).as_bytes()
                                        })
                                        .collect::<Vec<_>>()
                                })
                            })
                            .collect();
                        workers
                            .into_iter()
                            .flat_map(|w| w.join().unwrap())
                            .collect()
                    });
                    clock.elapsed().as_secs_f64() * 1000.
                })
                .collect();
            cpu.push(rate(median(times)));
        }
        let timed = |gpu: &mut rdv_cuda::Hasher| -> Result<[f64; 3]> {
            let mut stages = [Vec::new(), Vec::new(), Vec::new()];
            for _ in 0..c.runs {
                let (stage, digests) = gpu.profile(0, &messages)?;
                if digests != expected {
                    return Err("device digests differ from the CPU".into());
                }
                for (list, ms) in stages.iter_mut().zip(stage) {
                    list.push(ms);
                }
            }
            Ok(stages.map(median))
        };
        let [upload, kernel, download] = timed(&mut gpu)?;
        // Two buffers in turn, so transfers of one overlap the kernel of the other.
        let rounds = 8;
        let clock = Instant::now();
        for n in 0..rounds {
            if n >= 2 && gpu.wait(n % 2)?.len() != messages.len() {
                return Err("missing device digests".into());
            }
            gpu.submit(n % 2, &messages)?;
        }
        gpu.wait(0)?;
        gpu.wait(1)?;
        let overlapped = clock.elapsed().as_secs_f64() * 1000. / rounds as f64;
        let start = gpu.startup();
        println!(
            "{}",
            json!({"schema_version":1,"case":"gpu-hash","device":gpu.device_name(),"driver":gpu.driver_version(),
            "batch_mib":mib,"messages":messages.len(),"runs":c.runs,"open_ms":open_ms,"context_ms":start.context,
            "module_ms":start.module,"pinned_and_device_memory_ms":start.memory,"upload_ms":upload,"kernel_ms":kernel,
            "return_ms":download,"kernel_gib_s":rate(kernel),"upload_gib_s":rate(upload),
            "overlapped_gib_s":rate(overlapped),"cpu_1_gib_s":cpu[0],"cpu_8_gib_s":cpu[1],"correct":true})
        );
    }
    Ok(())
}
