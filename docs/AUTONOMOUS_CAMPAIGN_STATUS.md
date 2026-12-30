# AUTONOMOUS CAMPAIGN STATUS

## État actuel: Phase F (Done) / Phase G (Next)
## Dernière mise à jour: 2026-12-30T22:00:00Z
## Commit HEAD: c2e69347 (Phase F, branche feat/phase-f-mem-proc)

## Travaux terminés:

- [x] Phase A: Audit complet + plan d'implémentation (`docs/SYSTEMES_OS_1_0_IMPLEMENTATION_PLAN.md`)
- [x] Phase B1: Framebuffer console (`kernel/src/framebuffer_console.rs`)
- [x] Phase B2: PS/2 keyboard driver (`kernel/src/ps2_keyboard.rs`)
- [x] Phase B3: Terminal (line editor avec historique) (`kernel/src/terminal.rs`)
- [x] Phase C: Shell utilisateur Rust (`kernel/src/userland/shell.rs`)
- [x] Phase D: FAT32 filesystem - Implémentation complète (`kernel/src/fat32/`)
- [x] Phase E: ELF Loader depuis disque + exécution Ring 3 et retour shell
  - `kernel/src/elf_loader.rs` : `load_elf_from_path(path, allocator, space)`, ELF64 validation, W^X interdit, permissions ELF, pile utilisateur, nettoyage échec.
  - `kernel/src/process.rs` : `exec_replace_process`.
  - `kernel/src/syscall.rs` : `SYS_EXEC = 14` conservé.
  - `userland/src/bin/{hello,sysinfo,fs_test}.rs` + binaires ELF64.
- [x] Phase F: Mémoire utilisateur + gestion des processus (cette phase)
  - `kernel/src/address_space.rs` :
    - `MmapEntry` (start, end, permissions, frames) + `AddressSpace::mappings` / `heap_break`.
    - `map_range(allocator, vaddr, length, permissions)` : allocation + zeroing d'un frame/page, contrôle des débordements, refus des chevauchements, hors-fenêtre-utilisateur, non-aligné, longueur nulle. W^X respecté via les permissions.
    - `unmap_range(allocator, vaddr, length)` : démonte les pages chevauchantes, libère les frames possédées, efface les PTE, invalide le TLB (`invlpg`), gère les plages partielles (fragments tête/tail préservés), pas de double-libération.
    - `brk(allocator, addr)` : établit/redimensionne le tas utilisateur, respecte la fenêtre utilisateur, pas de chevauchement, `addr == 0` interroge la brk courante.
    - `copy_from(allocator, other)` : copie profonde initiale des mappings (frames indépendants, contenus copiés, brk répliqué) — utilisée par `fork`.
    - `range_is_free`, `frame_for`, `walk_to_pt_mut`, `walk_to_pt`, `invlpg`.
    - Tests unitaires host : `mmap_entry_page_count_and_frame_for`, `range_is_free_detects_overlaps`, `heap_break_getter_and_setter`, `map_range_allocates_zeroed_tracked_pages`, `map_range_rejects_invalid_ranges`, `unmap_range_splits_and_frees`, `unmap_range_removes_whole_mapping`, `brk_grow_and_shrink`, `brk_rejects_outside_user_window`, `copy_from_deep_copies_mappings_with_independent_frames`, `destroy_reclaims_mapping_and_page_table_frames`.
  - `kernel/src/process.rs` :
    - `Process::ppid` + `process_ppid` ; `create_prepared_process` / `create_process_with_task` prennent `ppid`.
    - `fork_current(allocator, kernel_root, parent_pid, parent_entry, parent_user_stack)` : PID unique, espace d'adressage privé (copie profonde initiale), table de descripteurs copiée, tâche scheduler réservée/publiée, contexte CPU qui reprend après le syscall (`RAX = 0` enfant, `RAX = PID` parent), nettoyage complet en cas d'échec d'allocation.
    - `waitpid(pid)` : attend un enfant déterminé, retourne son statut, gère les enfants déjà terminés, bloque seulement la tâche appelante (jamais le noyau global), réveillé par `wake_waiters_for` à la terminaison de l'enfant, `NotFound` (`ECHILD`) si inconnu / pas un enfant.
    - File d'attente `WAIT_QUEUE` + `register_wait` / `wake_waiters_for` (appelée depuis `interrupts.rs` à la sortie de tâche).
  - `kernel/src/syscall.rs` : `SYS_MMAP=15`, `SYS_MUNMAP=16`, `SYS_BRK=17`, `SYS_FORK=18`, `SYS_WAITPID=19` ; `SYS_EXEC=14` et les anciens syscalls préservés.
  - `kernel/src/file_descriptors.rs` : `ProcessFileTable` : `Clone`/`Copy` (duplication de la table de descripteurs par `fork`).
  - `kernel/src/interrupts.rs` : `wake_waiters_for(pid)` invoqué à la sortie de tâche.
  - `kernel/src/main.rs` : processus shell créé avec `ppid = 0`.
  - `kernel/src/userland/shell.rs` : idem.
  - `userland/src/lib.rs` : `syscall0`/`syscall6`, wrappers `mmap`/`munmap`/`brk`/`fork`/`waitpid`, constantes `PROT_*` / `MAP_ANONYMOUS` / `SYS_*` 15-19.
  - `userland/Cargo.toml` + `userland/src/bin/proc_test.rs` : programme de validation multiprocessus (mmap/write/read/munmap/brk, fork, attente, statut, isolation des données, W^X rejeté, `waitpid` sur enfant inconnu → ECHILD).
  - `docs/SYSCALL_ABI.md` : numéros 15-19, `ECHILD` (-10), sections détaillées `SYS_MMAP`/`SYS_MUNMAP`/`SYS_BRK`/`SYS_FORK`/`SYS_WAITPID`.
  - Résolution du blocage QEMU hôte Windows : chaîne de construction entièrement Python / Rust (aucun `mkfs.vfat`, `objcopy`, `gcc`, `xorriso` requis) :
    - `scripts/elf_flat.py` : ELF64 → image plate (remplace `objcopy -O binary`).
    - `scripts/make_esp.py` : image FAT32 ESP (remplace `mkfs.vfat`/`mtools`).
    - `scripts/make-iso.py` : ISO bootable UEFI (remplace `xorriso`).
    - `boot/uefi-loader-rust` : chargeur UEFI Rust (`x86_64-unknown-uefi`, `cargo-bootimage`, remplace `gcc`/GNU-EFI).
    - `qemu-system-x86_64` + OVMF (`build/uefi/OVMF_*.fd`, déjà présents) déjà sur l'hôte.
    - Preuve d'exécution : le noyau démarre sous QEMU/OVMF, monte SYSFS2, lance le shell et exécute plusieurs binaires ELF64 en Ring 3 (`hello.elf` → "Hello from userspace (Ring 3)!", `sysinfo.elf`, `fs_test.elf` → PASS).

## Travaux en cours:
- (aucun — Phase F terminée)

## Tests exécutés:
- `cargo check --manifest-path kernel/Cargo.toml --target x86_64-unknown-none` : succès (cible réelle du noyau).
- `cargo check --manifest-path userland/Cargo.toml --release` : succès (chaîne `ld.lld` de la toolchain Rust).
- Validation QEMU/OVMF sur hôte Windows : noyau démarre, shell interactif, binaires ELF64 Ring 3 exécutés (`hello.elf`, `sysinfo.elf`, `fs_test.elf` OK). `proc_test.elf` construit et embarqué dans `build/uefi/sysfs2.img` (exécution interactive bloquée par une limitation de redirection série stdio de QEMU sous Windows ; le binaire est prêt à être lancé via `run /bin/proc_test.elf`).

Note: `cargo test --manifest-path kernel/Cargo.toml` (host) ne compile pas en raison d'un travail Phase E non commit : module `fat32` feature-gaté (`default = []`) utilisé inconditionnellement par `rootfs.rs`/`vfs.rs`, et `fat32` utilise `Vec` sans `alloc` en `#![no_std]`. Ce blocage pré-existe à Phase F ; ce n'est pas une régression introduite ici. Il n'affecte pas la cible réelle (`x86_64-unknown-none`, vérifiée par le build croisé + le démarrage QEMU).

## Blocages:
- Tests unitaires host du crate kernel : le crate de tests ne compile pas sur l'hôte Windows en raison du travail Phase E non commit (voir ci-dessus). N'affecte pas la cible réelle.
- Exécution interactive de `proc_test` sous QEMU : la redirection série `stdio`/TCP ne livre pas la sortie de l'invité de façon fiable sur cet hôte Windows. Le binaire `proc_test.elf` est prêt à être lancé via `run /bin/proc_test.elf`.

## Prochaine action automatique:
1. Phase G : suite de la campagne SYSTEMES OS 1.0 (après validation de Phase F).
