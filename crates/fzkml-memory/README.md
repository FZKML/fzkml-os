# fzkml-memory

The physical frame allocator of [ADR 0006](../../docs/adr/0006-memory.md):
a binary buddy allocator built from a region list. This is the host-testable
part of KOS-203 ([#34](https://github.com/FZKML/fzkml-os/issues/34)). The
kernel supplies the region list and the bitmap storage: see
`kernel/src/frames.rs`, which also prints the statistics at boot, and the
`frames.*` in-kernel tests in `kernel/src/ktest.rs`.

- `no_std`, no `alloc`, and no `unsafe` code: the workspace's
  `unsafe_code = "forbid"` applies, and the crate is not on the unsafe
  allow-list. It never touches the memory it manages, only physical
  addresses. Its state lives in a `&mut [u64]` the caller provides.
- Memory map types come from `fzkml-boot-info` (ADR 0003). There are no
  third-party dependencies of its own.
- Builds for the host and for `x86_64-unknown-none`. `tools/ci/os-build.sh`
  lints and builds it for both.

```rust
// Usable memory above 1 MiB, from the validated BootInfo map.
// In the kernel the list lives in a static and is filled in place with
// `add_usable`: returned by value, its ~8 KiB copies overflowed the boot stack.
let mut regions = RegionList::<520>::usable(info.memory_map())?;
let span = RegionList::<520>::ram_span(info.memory_map()).unwrap();
// Bitmap storage: carved from the top of usable memory, mapped through the
// physmap by the kernel (its one unsafe step), then excluded.
let bitmap = regions.take_top(FrameAllocator::storage_words(span) as u64 * 8)?;
let storage: &mut [u64] = /* kernel: physmap slice over `bitmap` */;
let mut frames = FrameAllocator::new(span, storage)?;
for &r in regions.as_slice() {
    frames.add_region(r)?;
}
println!("{}", frames.stats()); // frames total=… free=… largest=… KiB

let p = frames.allocate(0)?;                    // one 4 KiB frame, highest first
let dma = frames.allocate_below(4, 1 << 32)?;   // 64 KiB below 4 GiB, lowest first
frames.free(p, 0)?;
// Later, when a reclaimable kind is released (ADR 0006):
frames.add_region(loader_reclaimable)?;
```

| Item | ADR 0006 rule |
|---|---|
| Orders `0..=MAX_ORDER` (10) | Largest block 4 MiB (open question M1) |
| Blocks aligned to their size in physical address | A 2 MiB block can back a large page |
| Eager merging with the buddy | The free set's representation is unique, so freeing everything restores the initial state exactly |
| `free` takes the order and checks it | Freeing a block that is misaligned, outside the span, never added, or partly free is an error, and changes nothing |
| `allocate` takes the highest block; `allocate_below` the lowest under a limit | Low memory lasts longest for DMA-limited devices |
| `RegionList::usable` | Only `Usable` entries, minus memory below 1 MiB, clipped at 64 TiB (counted in `clipped_bytes`) |
| `add_region` after build | Reclaimable kinds join later and merge with their neighbours. Memory added twice is refused |
| `Stats`: total, free, largest block | Printed at boot by the kernel |

Storage is about three bits per frame of span: one bitmap per order, a
summary bitmap over each, and a bitmap of managed frames. A search skips
4096 empty blocks per summary word. Allocation is linear in the span's
summary words in the worst case. That is measured in the kernel, not here.

## Tests

| Test | What it shows |
|---|---|
| `tests/examples.rs` | Exact results for region-list merging, overlap, clipping at 64 TiB, `exclude`, `take_top`, a BootInfo memory map, storage size, splitting, merging, address limits, reclaiming and the statistics line |
| `tests/properties.rs` | Over seeded random memory maps and operation sequences: no frame is handed out twice, and every block is aligned, inside usable memory and under its limit; free blocks never overlap allocated ones, and the statistics add up; out-of-memory only when nothing that fits is free; freeing everything returns exactly the initial state, including after allocating to exhaustion; order-0 exhaustion yields every frame once; bad frees are refused and change nothing; adding regions later equals adding them at once; the region list is exactly usable memory at or above 1 MiB minus exclusions |

`FZKML_PROPTEST_CASES=N` sets the number of cases for the randomised tests.
When this crate was added, two deliberate bugs were each caught: merging
disabled, and the double-free check weakened.
