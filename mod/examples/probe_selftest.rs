//! Windows-only self test of the probe's real memory reader.
//!
//! Builds a fake `GameDataMan` chain in this process, probes it through
//! [`nr_mod::probe::ProcessReader`] and checks that unreadable memory (null,
//! reserved, `PAGE_NOACCESS`, guard pages, ranges crossing into them) is
//! refused instead of faulting. Run it under Proton in a scratch prefix, never
//! against the game. Exit code 0 means every check passed.

#[cfg(not(windows))]
fn main() {
    eprintln!("probe_selftest only runs on Windows (build with cargo xwin, run with Proton)");
}

#[cfg(windows)]
fn main() {
    use nr_mod::probe::{MemoryReader, ProcessReader, load_image, pe_size_of_image, probe};
    use std::ffi::c_void;
    use std::ptr;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RESERVE, PAGE_GUARD, PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
        VirtualAlloc,
    };

    // Proton does not forward the console, so every line also goes to a file.
    fn say(line: &str) {
        use std::io::Write;
        println!("{line}");
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open("probe_selftest.log")
        {
            let _ = writeln!(f, "{line}");
        }
    }
    let mut failed = 0;
    let mut check = |name: &str, ok: bool| {
        say(&format!("{} {name}", if ok { "ok  " } else { "FAIL" }));
        if !ok {
            failed += 1;
        }
    };
    let r = ProcessReader::new();

    // Fake world on the heap (u64 vectors keep 8-byte alignment).
    let mut slot = vec![0u64; 1];
    let mut gdm = vec![0u64; 4];
    let mut pgd = vec![0u64; 0x100];
    let mut container = vec![0u64; 0x400];
    let mut shared_head = vec![0u64; 8];
    let mut hero_head = vec![0u64; 8];
    let mut hero_node = vec![0u64; 8];
    let mut hero_vessels = vec![0u64; 8];
    slot[0] = gdm.as_ptr() as u64;
    gdm[1] = pgd.as_ptr() as u64;
    let pgd_bytes = pgd.as_mut_ptr().cast::<u8>();
    // SAFETY: offsets stay inside the vectors allocated above.
    unsafe {
        *pgd_bytes.add(0xC7) = 5;
        pgd.as_mut_ptr()
            .add(0x6F8 / 8)
            .write(container.as_ptr() as u64);
        let c = container.as_mut_ptr().cast::<u8>();
        c.add(0x1F78).cast::<i32>().write_unaligned(100);
        let preset = c.add(0x30);
        *preset = 1;
        *preset.add(1) = 5;
        for (i, u) in "Selftest".encode_utf16().enumerate() {
            preset.add(4 + i * 2).cast::<u16>().write_unaligned(u);
        }
        preset.add(0x2C).cast::<u32>().write_unaligned(1234);
        preset.add(0x30).cast::<u32>().write_unaligned(77);
    }
    // Empty shared tree, hero tree with one node and an empty vessel tree.
    let sentinel = |v: &mut Vec<u64>| v.as_mut_ptr().cast::<u8>();
    // SAFETY: byte offsets inside the 64-byte vectors.
    unsafe {
        *sentinel(&mut shared_head).add(0x19) = 1;
        shared_head[1] = shared_head.as_ptr() as u64;
        *sentinel(&mut hero_head).add(0x19) = 1;
        hero_head[1] = hero_node.as_ptr() as u64;
        hero_node[0] = hero_head.as_ptr() as u64;
        hero_node[2] = hero_head.as_ptr() as u64;
        let n = hero_node.as_mut_ptr().cast::<u8>();
        *n.add(0x20) = 5;
        *n.add(0x29) = 3;
        n.add(0x2C).cast::<u32>().write_unaligned(1234);
        hero_node[7] = hero_vessels.as_ptr() as u64;
        *sentinel(&mut hero_vessels).add(0x19) = 1;
        hero_vessels[1] = hero_vessels.as_ptr() as u64;
    }
    container[1] = shared_head.as_ptr() as u64;
    container[4] = hero_head.as_ptr() as u64;

    let snap = probe(&r, slot.as_ptr() as u64);
    say(&format!("{snap:#?}"));
    check("fake chain: ok flag", snap.game_data_man_ok);
    check("fake chain: hero", snap.hero_type == Some(5));
    check(
        "fake chain: preset",
        snap.presets.len() == 1 && snap.presets[0].name == "Selftest",
    );
    check(
        "fake chain: hero tree",
        snap.per_hero.len() == 1 && snap.per_hero[0].cur_vessel_id == Some(1234),
    );
    check("fake chain: no notes", snap.notes.is_empty());

    // Readability rules.
    let mut b = [0u8; 8];
    check("null refused", !r.read(0, &mut b));
    check("low address refused", !r.read(0x1000, &mut b));
    // SAFETY: plain VirtualAlloc calls, the memory is never accessed directly.
    let (reserved, noaccess, guard) = unsafe {
        (
            VirtualAlloc(ptr::null(), 0x10000, MEM_RESERVE, PAGE_NOACCESS),
            VirtualAlloc(ptr::null(), 0x1000, MEM_COMMIT | MEM_RESERVE, PAGE_NOACCESS),
            VirtualAlloc(
                ptr::null(),
                0x2000,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE | PAGE_GUARD,
            ),
        )
    };
    check("reserved refused", !r.read(reserved as u64, &mut b));
    check("noaccess refused", !r.read(noaccess as u64, &mut b));
    check("guard page refused", !r.read(guard as u64, &mut b));

    // The validated writer (issue #29): stores only into committed read/write
    // memory, aligned, and only through the typed `Field` API.
    {
        use nr_mod::apply::{Field, MemoryWriter, ProcessWriter};
        let w = ProcessWriter;
        // SAFETY: plain allocations of this process, accessed only as bytes
        // through the reader and the writer under test.
        let (rw, ro) = unsafe {
            (
                VirtualAlloc(
                    ptr::null(),
                    0x1000,
                    MEM_COMMIT | MEM_RESERVE,
                    PAGE_READWRITE,
                ),
                VirtualAlloc(ptr::null(), 0x1000, MEM_COMMIT | MEM_RESERVE, PAGE_READONLY),
            )
        };
        let rw = rw as u64;
        let ro = ro as u64;
        let read32 = |a: u64| {
            let mut x = [0u8; 4];
            assert!(r.read(a, &mut x));
            u32::from_le_bytes(x)
        };
        // A fake vessel node whose handle slot 0 is the first dword of `rw`.
        let node = rw - 0x24;
        for slot in 0..6 {
            let f = Field::vessel_relic(node, slot).unwrap();
            check("relic field address", f.address() == rw + 4 * slot as u64);
            check(
                "relic write ok",
                w.write_u32(f, 0xC080_0000 + slot as u32).is_ok(),
            );
        }
        check(
            "relic writes read back",
            (0..6).all(|i| read32(rw + 4 * i) == 0xC080_0000 + i as u32),
        );
        check("neighbour dword untouched", read32(rw + 24) == 0);
        check("first dword is slot 0", read32(rw) == 0xC080_0000);
        // The hero's current vessel dword is at node+0x2C.
        let hero = rw + 0x100 - 0x2C;
        check(
            "current vessel write",
            w.write_u32(Field::current_vessel(hero), 4001).is_ok(),
        );
        check("current vessel read back", read32(rw + 0x100) == 4001);
        // Undo-style restore.
        check(
            "restore",
            w.write_u32(Field::current_vessel(hero), 4000).is_ok(),
        );
        check("restored", read32(rw + 0x100) == 4000);
        // Refusals: read-only page, guard page, unmapped, null, misaligned.
        let refused = |node: u64| w.write_u32(Field::current_vessel(node), 7).is_err();
        check("read-only page refused", refused(ro - 0x2C));
        check("read-only page unchanged", read32(ro) == 0);
        check("guard page refused", refused(guard as u64 - 0x2C));
        check("noaccess page refused", refused(noaccess as u64 - 0x2C));
        check("reserved refused", refused(reserved as u64 - 0x2C));
        check("null-ish refused", refused(0));
        check("misaligned refused", refused(rw - 0x2C + 2));
        check("misaligned left memory alone", read32(rw + 0x100) == 4000);
    }
    let mut both = [0u8; 16];
    let edge = slot.as_ptr() as u64;
    check("own heap readable", r.read(edge, &mut both[..8]));
    // A readable page followed by a guard page: a read across must fail.
    // SAFETY: as above.
    let two = unsafe {
        VirtualAlloc(
            ptr::null(),
            0x2000,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_READWRITE,
        )
    };
    let mut prot = 0u32;
    // SAFETY: protects the second page of the allocation made above.
    let ok = unsafe {
        windows_sys::Win32::System::Memory::VirtualProtect(
            two.cast::<u8>().add(0x1000).cast::<c_void>(),
            0x1000,
            PAGE_NOACCESS,
            &mut prot,
        )
    };
    check("virtualprotect", ok != 0);
    let tail = two as u64 + 0x1000 - 8;
    check("read ending at the page edge", r.read(tail, &mut b));
    check(
        "read crossing into noaccess refused",
        !r.read(tail + 4, &mut b),
    );

    // The module image itself.
    // SAFETY: null asks for the process executable handle.
    let base = unsafe { GetModuleHandleW(ptr::null()) } as usize as u64;
    let img = load_image(&r, base);
    check(
        "module image loads and sizes match",
        img.as_ref()
            .is_ok_and(|i| pe_size_of_image(i) == Some(i.len() as u32)),
    );
    // Heap scan (issue #28): plant a fake object whose first word is a
    // made-up vtable value and look for exactly that one.
    {
        use nr_mod::screen::{AddressSpace, RealPace, Target, scan, scan_stacks, stack_ranges};
        let fake_base = 0x7ff6_1234_0000u64;
        let mut object = vec![0u64; 0x2000];
        object[0x100] = fake_base + 0x40;
        let targets = [Target::new("Planted", fake_base, 0x40)];
        let stack = nr_mod::screen::own_stack_window();
        let stacks = r.thread_stacks();
        say(&format!("thread stacks: {stacks:x?}"));
        let here = &stack as *const _ as u64;
        check(
            "own stack is among the thread stacks",
            stacks.iter().any(|t| (t.low..t.high).contains(&here)),
        );
        let ranges = stack_ranges(&stacks);
        let found = scan(&r, &targets, &[stack], &ranges, &mut RealPace::new());
        say(&format!(
            "heap scan: {:?} object at {:#x} here {:#x} hits {:x?}",
            found.info,
            object.as_ptr() as u64,
            here,
            found.hits[0]
        ));
        // A transient copy of the value may sit elsewhere in the heap (a
        // spill of the compiler or the runtime), so the planted object is
        // checked by address rather than by an exact count.
        let planted = object.as_ptr() as u64 + 0x100 * 8;
        check(
            "heap scan finds the planted object by address",
            found.hits[0].addresses.contains(&planted) && found.hits[0].count <= 3,
        );
        check(
            "heap scan completes",
            found.info.complete && found.info.bytes_scanned > 0,
        );
        // Stack scan: plant the value in a local array and find it by key.
        let on_stack = std::hint::black_box([fake_base + 0x40, 0, 0, 0]);
        let at = on_stack.as_ptr() as u64;
        let t0 = std::time::Instant::now();
        let sres = scan_stacks(&r, &targets, &stacks, &[]);
        let took = t0.elapsed();
        say(&format!(
            "stack scan: {} bytes, {} hits, {took:?}",
            sres.bytes_scanned,
            sres.hits.len()
        ));
        check(
            "stack scan finds the planted stack value",
            sres.hits.iter().any(|h| h.address == at),
        );
        check("stack scan is fast", took.as_millis() < 50);
        check(
            "stack scan reads only a small committed part",
            sres.bytes_scanned > 0 && sres.bytes_scanned < 64 << 20,
        );
        std::hint::black_box(on_stack);
        object[0x100] = 0;
        let again = scan(&r, &targets, &[stack], &ranges, &mut RealPace::new());
        check(
            "scan after clearing no longer finds the planted object",
            !again.hits[0].addresses.contains(&planted),
        );
    }
    drop((
        slot,
        gdm,
        pgd,
        container,
        shared_head,
        hero_head,
        hero_node,
        hero_vessels,
    ));
    say(&format!("failed checks: {failed}"));
    std::process::exit(if failed == 0 { 0 } else { 1 });
}
