# AUTONOMOUS CAMPAIGN STATUS

## État actuel: PHASE_E_ELF_LOADER (Done) / Phase F (Next)
## Dernière mise à jour: 2026-12-30T21:00:00Z
## Commit HEAD: e653d474

## Travaux terminés:
- [x] Phase A: Audit complet + plan d'implémentation (`docs/SYSTEMES_OS_1_0_IMPLEMENTATION_PLAN.md`)
- [x] Phase B1: Framebuffer console (`kernel/src/framebuffer_console.rs`)
  - Console texte complète sur framebuffer GOP UEFI
  - Gestion curseur (ligne, colonne), dimensions
  - Défilement (scroll up) par copie de lignes
  - Effacement écran (`clear`)
  - Couleurs (foreground/background)
  - Protection bornes mémoire
  - API : `write_str`, `write_char`, `newline`, `clear`, `set_colors`, `set_cursor`, `get_cursor`, `draw_cursor`
  - Intégré dans `main.rs` (remplace la barre de démarrage)
  - Tests unitaires : validation paramètres, dimensions, écriture avec wrap, backspace
- [x] Phase B2: PS/2 keyboard driver (`kernel/src/ps2_keyboard.rs`)
  - Initialisation contrôleur i8042 (désactiver ports, flush buffer, activer IRQ1)
  - Gestion scancodes Set 1 (make/break, préfixes E0/E1)
  - Table traduction scancode → ASCII (layout US)
  - Touches modificateurs : Shift, Ctrl, Alt, Caps Lock, Num Lock, Scroll Lock
  - Buffer circulaire événements (taille 256)
  - Non-bloquant : `poll_key()` retourne événement ou `None`
  - Gestion LEDs (Caps/Num/Scroll Lock)
  - Handler IRQ1 (vector 0x21) installé dans IDT
  - Dispatch Rust `systemes_keyboard_irq_dispatch` dans `apic.rs`
  - Intégré dans `main.rs` (initialisation après framebuffer console)
  - Tests unitaires : scancode_to_ascii, map_letter, buffer clavier
- [x] Phase B3: Terminal (line editor avec historique) (`kernel/src/terminal.rs`)
  - Buffer ligne (256 octets), position curseur
  - Touches : caractères imprimables, Backspace, Flèches gauche/droite, Entrée, Ctrl+C, Ctrl+L
  - Historique (anneau 16 entrées) : Flèche haut/bas
  - Affichage écho sur console framebuffer
  - Non-bloquant : `process_keys()` retourne `Option<[u8; 256]>`
  - Navigation curseur : Home, End, Ctrl+Gauche/Droite
  - Suppression : Backspace, Delete (touche Suppr)
  - Contrôles : Ctrl+C (annule ligne), Ctrl+L (efface écran)
  - Historique : navigation haut/bas avec anneau 16 entrées
  - API : `read_line()`, `write_str()`, `write_line()`, `set_prompt()`, `clear_screen()`
  - Tests unitaires : insertion, suppression, navigation curseur
- [x] Phase C: Shell utilisateur Rust (`kernel/src/userland/shell.rs`)
  - Parser robuste : tokenization, quotes, échappement
  - Table de commandes avec 16 commandes
  - Commandes implémentées : help, clear, version, uptime, meminfo, cpuinfo, ps, ls, pwd, cd, mkdir, touch, cat, write, rm, truncate, reboot
  - Variables d'environnement : `PWD` (via état shell)
  - Historique commandes (partagé avec terminal)
  - Gestion erreurs : messages compréhensibles, codes retour
  - Intégré comme kernel task dans `main.rs` (lancé au boot normal)
  - Utilise VFS pour opérations fichiers (ls, cat, write, mkdir, touch, rm, truncate)
  - Tests unitaires : parsing, résolution chemin, état shell
- [x] Phase D: FAT32 filesystem - Implémentation complète
  - `bpb.rs` : Parsing et validation BPB (§2.1), validation secteur de secours, rejet volumes sans FSInfo/BkBootSec
  - `fat.rs` : Opérations FAT (lecture/écriture entrées, deux copies FAT#1→FAT#0, ordre dédié entrée 1 pour ClnShutBit), parcours chaînes borné, allocation/libération clusters
  - `lfn.rs` : Noms longs UTF-16 (création/lecture entrées LFN, checksum, terminaison multiple de 13 sans terminateur, case folding Unicode 15.1, décodage CP437 pour noms courts)
  - `dir.rs` : Entrées de répertoire 8.3 + LFN, lecture répertoire avec assemblage LFN, génération alias 8.3, horodatages (LstAccDt=0)
  - `file.rs` : Opérations fichier (read/write/truncate/create/remove), allocation chaîne avec zéro-remplissage avant FAT, archive bit, troncature (EOC avant libération), open_file
  - `cluster.rs` : Conversion cluster↔LBA, lecture/écriture/zéro-remplissage clusters
  - `fs_info.rs` : Invalidation advisory pré-commit (Free_Count/Nxt_Free=0xFFFFFFFF), primaire uniquement
  - `vfs_backend.rs` : Intégration VFS avec FileId::Fat, montage FAT32, résolution chemins
  - Intégration dans `lib.rs` : `pub mod fat32; pub mod rtc;`
  - `FileId` étendu dans `vfs.rs` : `Inode(u32)` | `Fat(u64, u32, u32, u32, u32)`
  - **VFS Backend Fat32 complet** : `mount_fat32`, `open`, `read`, `write_persistent`, `close`, `read_dir` pour FAT32
  - **Opérations persistantes FAT32** : `create_fat32_file`, `create_fat32_dir`, `remove_fat32_file`, `remove_fat32_empty_dir`, `truncate_fat32_file`
  - **Rootfs helpers unifiés** : `create_file`, `create_dir`, `remove_file`, `remove_empty_dir`, `truncate_file`, `vfs_exists`, `is_directory` (SYSFS2 + FAT32)
  - **Backend-agnostic shell** : Le shell utilise désormais les helpers rootfs unifiés
- [x] Scripts de test : `scripts/qemu-fat32-test.sh` (création image FAT32, test boot, persistance reboot)
- [x] Phase E: ELF Loader depuis disque + exécution Ring 3 et retour shell
  - `kernel/src/elf_loader.rs` : `load_elf_from_path(path, allocator, space)` lit l'ELF depuis le VFS (`rootfs::read_file`), valide l'ELF64 (magie, classe, machine, type, en-têtes, segments PT_LOAD, bornes, débordements arithmétiques, alignements, chevauchements, point d'entrée dans segment executable), applique les permissions ELF, interdit W^X, alloue/mappe les pages utilisateur, initialise la pile, nettoyage complet en cas d'échec.
  - `kernel/src/process.rs` : `exec_replace_process(pid, new_space, entry, user_stack)` remplace l'image en place en préservant le PID et la tâche scheduler.
  - `kernel/src/syscall.rs` : syscall `SYS_EXEC = 14` (`exec_user_program`) — charge depuis le VFS, bascule CR3, reprend en Ring 3 au point d'entrée.
  - `kernel/src/userland/shell.rs` : commande `exec <path>` (lance le programme, attend la terminaison, revient au shell), partagée avec `run`.
  - `kernel/src/memory.rs` : allocateur de frames global accessible depuis le dispatcher syscall.
  - `userland/src/lib.rs` : `SYS_EXEC = 14` + `exec(path)` wrapper.
  - `userland/src/bin/{hello,sysinfo,fs_test}.rs` + ELF64 binaires générés dans `userland/elf/*.elf` (validés par `ElfImage::parse`).
  - Tests unitaires : parse des trois ELF générés, rejet quand aucun FS n'est monté.

## Travaux en cours:
- Phase E (implémentation noyau terminée) : validation end-to-end QEMU bloquée par l'absence de la chaîne de croisée hôte (pas de `mkfs.vfat`, `objcopy`, `gcc`, `xorriso` sur cet hôte Windows) — `scripts/qemu-fat32-test.sh` ne peut pas être construit/exécuté ici. Les binaires ELF64 sont générés et validés par `ElfImage::parse` ; l'exécution UEFI/QEMU reste à valider sur un hôte avec la chaîne de compilation croisée.

## Tests exécutés:
- `cargo test --manifest-path kernel/Cargo.toml` : 229 tests passés, 0 échoué (dont 3 tests de parse des ELF générés).
- `cargo check --target x86_64-unknown-none` : succès.

## Blocages:
- QEMU end-to-end (`scripts/qemu-fat32-test.sh`) non exécutable sur cet hôte : outils de construction d'image FAT32 / chaîne de lien ELF absents. À reprendre sur un hôte Linux avec `mkfs.vfat`, `objcopy`, `gcc`, `xorriso`.

## Prochaine action automatique:
1. Phase F : mémoire et processus (`mmap`/`munmap`/`brk`, `fork`/`waitpid` robuste, `Process::spawn`).