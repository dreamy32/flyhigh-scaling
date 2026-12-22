use super::*;

#[test]
fn samples_this_process_on_the_gpu() {
    let gpu = Gpu::open().expect("GPU performance counters");
    gpu.collect();
    thread::sleep(PERIOD);
    let started = std::time::Instant::now();
    gpu.collect();
    let (engines, vram) = (gpu.engines(), gpu.memory());
    println!("one GPU sample took {:?}", started.elapsed());
    println!("gpu {engines:.3} vram {vram}");
    assert!((0.0..=1.0).contains(&engines));
}

#[test]
#[ignore = "timing on this machine"]
fn counter_timings() {
    let started = std::time::Instant::now();
    let gpu = Gpu::open().expect("GPU performance counters");
    println!("open {:?}", started.elapsed());
    let at = std::time::Instant::now();
    gpu.collect();
    println!("first collection {:?}", at.elapsed());
    let at = std::time::Instant::now();
    gpu.collect();
    println!("second collection {:?}", at.elapsed());
    let at = std::time::Instant::now();
    let adapters = gpu.values(gpu.adapters);
    println!(
        "adapter values {:?}: {} instances",
        at.elapsed(),
        adapters.len()
    );
    let at = std::time::Instant::now();
    while adapter_used("luid_").is_none() {
        thread::sleep(std::time::Duration::from_millis(10));
    }
    println!("first adapter figure from the sampler {:?}", at.elapsed());
}

#[test]
fn an_old_sample_is_not_a_reading() {
    let measured = Measured::default();
    assert!(measured.latest().is_none());
    let sample = Sample {
        gpu: 0.5,
        vram: 7,
        gpu_all: 0.75,
        vram_all: 9,
    };
    let reading = |at| Reading {
        at,
        sample,
        adapters: vec![("luid_0x00000000_0x0000d1a5_phys_0".to_owned(), 5)],
    };
    let old = Instant::now().checked_sub(STALE * 2).unwrap();
    *measured.latest.lock().unwrap() = Some(reading(old));
    assert!(measured.latest().is_none());
    assert_eq!(measured.adapter_used("luid_0x00000000_0x0000d1a5"), None);
    *measured.latest.lock().unwrap() = Some(reading(Instant::now()));
    assert_eq!(measured.latest().map(|sample| sample.vram), Some(7));
    assert_eq!(measured.adapter_used("luid_0x00000000_0x0000d1a5"), Some(5));
}

#[test]
fn the_sampler_waits_for_a_reader() {
    let measured = std::sync::Arc::new(Measured::default());
    let (woken, wake) = std::sync::mpsc::channel();
    let sampler = {
        let measured = measured.clone();
        thread::spawn(move || {
            measured.wait_for_reader();
            woken.send(()).unwrap();
        })
    };
    assert!(wake.recv_timeout(Duration::from_millis(100)).is_err());
    measured.latest();
    assert!(wake.recv_timeout(Duration::from_secs(5)).is_ok());
    sampler.join().unwrap();
}
