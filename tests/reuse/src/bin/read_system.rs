//! Read only the supplied process IDs, RAM counters and test volume.
use std::time::Instant;
use sysinfo::{Disks, Pid, ProcessesToUpdate, System};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let volume = args.next().ok_or("missing test volume")?;
    let parent = Pid::from_u32(args.next().ok_or("missing PID")?.parse()?);
    let system = Pid::from_u32(4);
    let mut data = System::new()?;
    for _ in 0..3 {
        let start = Instant::now();
        data.refresh_processes(ProcessesToUpdate::Some(&[parent, system]), true);
        let proc_us = start.elapsed().as_micros();
        let start = Instant::now();
        data.refresh_memory();
        let mem_us = start.elapsed().as_micros();
        let start = Instant::now();
        let disks = Disks::new_with_refreshed_list()?;
        let disk = disks
            .iter()
            .find(|d| {
                d.mount_point()
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&volume)
            })
            .ok_or("missing test volume")?;
        let disk_us = start.elapsed().as_micros();
        let caller = data.process(parent).ok_or("caller invisible")?;
        let restricted = data.process(system);
        println!(
            "{} {} {} {} {} {} {} {} {} {} {} {}",
            caller.pid(),
            caller.exe().is_some() as u8,
            restricted.is_some() as u8,
            restricted.and_then(|p| p.exe()).is_some() as u8,
            data.total_memory(),
            data.available_memory(),
            data.free_memory(),
            disk.total_space(),
            disk.available_space(),
            proc_us,
            mem_us,
            disk_us
        );
    }
    Ok(())
}
