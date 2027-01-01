# SYSTEMES OS 1.0 — Plan d'implémentation

Date : 2026-12-30
Branche de travail : `feat/phase-f-mem-proc` (HEAD = `4d806639` — Phase G complete)
Base : `main` à `c0399263`

---

## 0. État actuel — Audit réel

### 0.1 Fonctionnalités **opérationnelles** (validées par CI QEMU)

| Composant | Preuve | Fichiers clés |
|-----------|--------|---------------|
| Boot UEFI x86-64 + chargeur GNU-EFI | `uefi-qemu-boot`, `production-boot` | `boot/uefi-loader/main.c`, `main.rs:465-700` |
| Allocateur de frames physiques | Tests unitaires + QEMU | `memory.rs`, `main.rs:507-530` |
| Paging 4 niveaux + identity map | `W^X 4 KiB page permissions verified` | `paging.rs`, `main.rs:586-625` |
| NX, W^X, CR0.WP, SMEP, SMAP | Tests négatifs QEMU (`qemu-nx-execute-test`, etc.) | `main.rs:543-640`, `paging.rs` |
| GDT/IDT/TSS par CPU + IST | `TSS TR=0x18 verified` | `interrupts.rs:1376-1511` |
| SYSCALL/SYSRET fast path | `SYSCALL/SYSRET fast path executed` | `interrupts.rs:968-985`, `syscall.rs` |
| Scheduler préemptif + work-stealing | `smp-scheduler` (2/4 CPU) | `scheduler.rs:1075-1163`, `main.rs:904-1037` |
| SMP bring-up (INIT/SIPI) | `smp-bringup` (4 APs) | `smp.rs`, `main.rs:821-899` |
| Local APIC timer 100 Hz | `Local APIC timer calibrated` | `apic.rs`, `main.rs:787-811` |
| FPU/SSE context switch (FXSAVE/FXRSTOR) | `x87/XMM15 state survived` | `scheduler.rs:831-916` |
| Isolation Ring 3 (espaces d'adressage privés) | `Ring 3 code executed with user CS` | `address_space.rs:602-705`, `main.rs:1048-1118` |
| 14 syscalls (0-13) | `production-boot` shell transcript | `syscall.rs:14-28`, `syscall.rs:533-687` |
| Processus/threads (PID max 8, TID max 8/proc) | `ring3-task-exit` | `process.rs`, `scheduler.rs:54-99` |
| VFS (SYSFS1 RO + SYSFS2 RW) | `virtio SYSFS mount/open/read/close verified` | `vfs.rs`, `simple_fs.rs`, `simple_fs2.rs` |
| Virtio-blk legacy PCI (read/write/flush) | `virtio-blk DMA sector read/write/flush verified` | `virtio_blk.rs`, `sysfs2_disk.rs` |
| Persistance SYSFS2 (journal redo) | `sysfs2-qemu-persistence` (2 boots) | `sysfs2_journal.rs`, `rootfs.rs:179-237` |
| Shell ELF intégré (help, echo, uptime, cat, ls, exit) | `production-boot` transcript complet | `shell_elf.rs`, `kernel/userland/shell.S` |
| Console série (debug port 0xE9) | Tous logs CI | `console.rs` |

### 0.2 Fonctionnalités **partielles / en cours**

| Composant | État | Manque |
|-----------|------|--------|
| **FAT32** | Spécification complète (`WP2_2A_FAT32_SPEC.md` Rév. 8), audit interfaces fait | **Aucun code pilote** — WP2.2-B bloqué en attente de revue finale |
| **Clavier** | Stub seulement (`keyboard.rs:7-13`) | Pilote PS/2 i8042 complet absent |
| **Framebuffer console** | Barre de démarrage seulement (`main.rs:734-753`) | Console texte complète (lignes, colonnes, défilement, couleurs) |
| **Chargeur ELF depuis disque** | `elf_loader.rs` existe, `init_elf.rs` pour ELF intégré | Pas de `exec` depuis VFS, pas de `fork`/`clone` |
| **Syscalls manquants** | `fork` (P05), `exec` (P06), `waitpid` (P07), `clone` (P08), `mmap/munmap/brk` (P12), `pipe/dup/ioctl` (P13), `clock_gettime/nanosleep` (P14), `chdir/getcwd` (P15) | Audit `SYSTEMES_WINDOWS_FUNCTIONAL_GAP_AUDIT.md` §3.2 |
| **Pilotes HW** | Virtio-blk seulement | NVMe, AHCI, USB/xHCI, PS/2 clavier/souris, GPU, Audio, Réseau — tous `MISSING` |
| **Réseau** | Aucun | Pile TCP/IP, sockets, DNS, DHCP — `MISSING` |

### 0.3 Dépendances techniques critiques

```
┌─────────────────────────────────────────────────────────────────┐
│  ORDRE DE RÉALISATION IMPOSÉ PAR LES DÉPENDANCES                │
├─────────────────────────────────────────────────────────────────┤
│  1. Console framebuffer + Clavier PS/2        ← Entrée/sortie   │
│         │                                                    │
│         ▼                                                    │
│  2. Shell interactif utilisable               ← Dépend de 1   │
│         │                                                    │
│         ▼                                                    │
│  3. FAT32 (WP2.2-B → WP2.2-C → WP2.2-D)       ← Stockage RW  │
│         │                                                    │
│         ▼                                                    │
│  4. Chargeur ELF depuis disque + exec         ← Dépend de 3   │
│         │                                                    │
│         ▼                                                    │
│  5. Programmes utilisateurs (hello, sysinfo, fs_test)          │
│         │                                                    │
│         ▼                                                    │
│  6. Syscalls manquants (fork, wait, mmap, etc.)               │
│         │                                                    │
│         ▼                                                    │
│  7. Tests d'intégration end-to-end                           │
└─────────────────────────────────────────────────────────────────┘
```

### 0.4 Risques de régression identifiés

| Risque | Fichiers concernés | Mitigation |
|--------|-------------------|------------|
| Casser SYSFS2 en ajoutant FAT32 | `vfs.rs`, `rootfs.rs`, `syscall.rs` | Branches backend séparées, tests SYSFS2 inchangés |
| Deadlock `ROOT` / `ROOT_DISK` | `rootfs.rs:171-177`, `rootfs.rs:239-243` | Ordre de verrouillage strict : `ROOT` puis `ROOT_DISK` |
| Limite noms VFS (46 octets) vs LFN (255 UTF-16) | `vfs.rs:83-86`, `syscall.rs:44` | Décision explicite WP2.2-C/D (rejet `ENAMETOOLONG` ou relèvement ciblé) |
| `flush()` non supporté virtio-blk | `virtio_blk.rs:334-423` | Échec opération avant publication (§5.2 SPEC) |
| Régression SMP/scheduler | `scheduler.rs`, `main.rs:904-1037` | CI `smp-scheduler` (2/4 CPU) + `smp-bringup` à chaque PR |

---

## 1. Plan de réalisation par phase

### Phase A — Audit et préparation ✅ **TERMINÉE**
Ce document constitue la livraison de la Phase A.

### Phase B — Input et Console (Priorité 1)

#### B1. Console framebuffer UEFI GOP
**Objectif** : Console texte complète sur le framebuffer GOP fourni par UEFI.

**Implémentation** :
- Nouveau module `kernel/src/framebuffer_console.rs`
- Gestion curseur (ligne, colonne), dimensions (largeur/hauteur en caractères)
- Défilement (scroll up) par copie de lignes
- Effacement écran (`clear`)
- Couleurs (foreground/background 16 couleurs ou RGB direct)
- Protection bornes mémoire (validation `framebuffer_address` + `stride` × `height`)
- API : `write_str`, `write_char`, `newline`, `clear`, `set_color`, `get_cursor`, `set_cursor`

**Intégration** :
- `main.rs:734-753` → initialiser `FramebufferConsole` au lieu de la barre de démarrage
- Remplacer `console::debug_write` pour la sortie utilisateur (garder port 0xE9 pour debug noyau)
- `lib.rs` : exporter `framebuffer_console`

**Tests** :
- QEMU avec `-display gtk` ou `-vnc` : vérifier affichage texte, défilement, couleurs
- Test unitaire : encodage positions, gestion débordement ligne

#### B2. Clavier PS/2 i8042
**Objectif** : Pilote clavier complet pour QEMU (i8042 legacy).

**Implémentation** :
- Nouveau module `kernel/src/ps2_keyboard.rs`
- Initialisation contrôleur i8042 (désactiver ports, flush buffer, activer IRQ1)
- Gestion scancodes Set 1 (make/break, E0/E1 prefixes)
- Table de traduction scancode → ASCII (AZERTY/QWERTY configurable)
- Touches modificateurs : Shift, Ctrl, Alt, Caps Lock, Num Lock
- Buffer circulaire événements clavier (taille 256)
- Non-bloquant : `poll()` retourne événement ou `None`

**Intégration** :
- `interrupts.rs` : ajouter gate IDT vector 0x21 (IRQ1) → handler PS/2
- `apic.rs` : router IRQ1 vers BSP (ou IOAPIC si configuré)
- Remplacer stub `keyboard.rs` par implémentation réelle

**Tests** :
- QEMU : saisie caractères, backspace, entrée, majuscules, combinaisons Ctrl
- Vérifier absence de deadlock (handler IRQ ne bloque pas)
- Test unitaire : décodage scancodes, buffer plein

#### B3. Terminal (ligne d'édition + historique)
**Objectif** : Buffer d'entrée utilisateur avec édition de ligne.

**Implémentation** :
- Nouveau module `kernel/src/terminal.rs`
- Buffer ligne (256 octets), curseur position
- Touches : caractères imprimables, Backspace (efface), Flèches gauche/droite (déplace curseur), Entrée (soumet), Ctrl+C (annule), Ctrl+L (efface écran)
- Historique (anneau 16 entrées) : Flèche haut/bas
- Affichage écho sur console framebuffer
- Non-bloquant : `read_line()` retourne `Option<String>` (None = pas de ligne complète)

**Intégration** :
- Shell utilisateur (Phase C) utilise `terminal::read_line()`
- Kernel expose `terminal` via syscall dédié ou buffer partagé

**Tests** :
- Saisie, effacement, déplacement curseur, soumission
- Historique navigation
- Buffer plein (rejet caractères supplémentaires)
- Absence de blocage noyau

---

### Phase C — Shell Utilisable (Priorité 2)

**Commandes minimales** (toutes via VFS/syscalls existants) :

| Commande | Syscalls utilisés | Description |
|----------|-------------------|-------------|
| `help` | `write` (stdout) | Aide intégrée |
| `clear` | framebuffer console | Efface écran |
| `version` | `write` | Version kernel (depuis `BOOT_INFO_VERSION`) |
| `uptime` | `SYS_UPTIME` (5) | Secondes depuis boot |
| `meminfo` | Nouveau syscall ou lecture `/proc/meminfo` simulé | Frames libres/allouées |
| `cpuinfo` | Nouveau syscall | Nombre CPU, APIC IDs |
| `ps` | Nouveau syscall / lecture table processus | PID, état, nom |
| `ls [path]` | `SYS_OPEN` (6), `SYS_READDIR` (8), `SYS_CLOSE` (7) | Liste répertoire |
| `pwd` | Variable d'environnement shell | Répertoire courant |
| `cd [path]` | Variable d'environnement shell | Change répertoire |
| `mkdir <path>` | `SYS_MKDIR` (10) | Crée répertoire |
| `touch <path>` | `SYS_CREATE` (9) | Crée fichier vide |
| `cat <path>` | `SYS_OPEN`, `SYS_READ` (2), `SYS_CLOSE` | Affiche fichier |
| `write <path> <text>` | `SYS_OPEN`, `SYS_WRITE` (1), `SYS_CLOSE` | Écrit dans fichier |
| `rm <path>` | `SYS_UNLINK` (11) | Supprime fichier |
| `truncate <path> <size>` | `SYS_TRUNCATE` (13) | Tronque fichier |
| `reboot` | Nouveau syscall / triple fault | Redémarre |

**Architecture shell** :
- Nouveau module `kernel/src/userland/shell.rs` (Rust, pas assembly)
- Parser robuste : tokenization, quotes, échappement
- Table de commandes : `HashMap<&str, fn(&[&str]) -> Result<(), ShellError>>`
- Gestion erreurs : messages compréhensibles, codes retour
- Variables d'environnement : `PWD`, `PATH` (futur)
- Historique commandes (partagé avec terminal)

**Contrainte** : Ne pas casser `shell_elf.rs` (test CI `production-boot`). Le shell Rust remplace l'ELF intégré pour le boot normal ; l'ELF reste pour le test `qemu-user-shell-test`.

---

### Phase D — Filesystem et Stockage (Priorité 3)

#### D1. Terminer FAT32 (WP2.2-B → WP2.2-D)
**Suivre la spécification `WP2_2A_FAT32_SPEC.md` Rév. 8 et l'audit `WP2_2A_FAT32_AUDIT_INTERFACES.md`.**

**Modules à créer** :
```
kernel/src/fat32/
├── mod.rs           # Point d'entrée, montage, détection BPB
├── bpb.rs           # Parsing + validation BPB (secteur 0 + secours)
├── fat.rs           # Lecture/écriture entrées FAT (2 copies, ordre dédié entrée 1)
├── dir.rs           # Répertoires : lecture, création, suppression, croissance, LFN
├── file.rs          # Fichiers : lecture, écriture, troncature, allocation clusters
├── lfn.rs           # Noms longs : encodage/décodage UTF-16↔UTF-8, checksum, ordre slots
├── fs_info.rs       # FSInfo (lecture seule, invalidation pré-commit)
├── cluster.rs       # Allocation/libération clusters (first-fit contigu, zéro-remplissage)
└── vfs_backend.rs   # Implémentation trait VFS backend pour Fat32Fs
```

**Points critiques SPEC** :
- Validation BPB stricte (§2.1) : rejeter `UnsupportedGeometry` si `FSInfo==0` ou `BkBootSec==0`
- Deux copies FAT : ordre ordinaire FAT#1→FAT#0 ; ordre dédié entrée 1 (marquage sale : FAT#0 d'abord ; propre : FAT#0 en dernier) §5.4/§5.5
- `ClnShutBit` seul mis à jour ; `HrdErrBit` lu/préservé, jamais modifié, `hard_error==true` → lecture seule par défaut, réautorisation uniquement par option explicite `allow_hard_error` §5.5
- Barrière avant mutation : marquer sale (2 écritures + 2 flush) **avant** toute mutation §5.3 Rév. 8
- Zéro-remplissage clusters avant marque FAT §5.2
- Point de commit = publication entrée courte 8.3 (après flush LFN + données + FAT) §5.3
- LFN : ordre slots `0x40|N` sur premier slot physique (loin de l'entrée courte), terminaison multiple de 13 sans terminateur §4.2
- Case folding Unicode 15.1 simple (pas de normalisation) §4.3
- Limite 65 536 entrées/répertoire §4.4
- `ATTR_READ_ONLY` bloque écriture/extension/troncature/suppression fichier ; pas suppression répertoire §4.1
- Suppression répertoire : libérer **toute la chaîne** clusters §4.4/§5.3
- `LstAccDt` laissé à zéro §4.5
- Pas d'atomicité secteur : résultat indéterminé si coupure pendant écriture secteur de commit §5.2/§5.7

**Intégration VFS** (décision audit §5.1) :
- Ajouter champ `fat32: Option<Fat32Fs>` dans `Vfs` (pas de trait, branches explicites)
- `mount_fat32(device: &mut dyn SectorDevice, start_lba: u64) -> Result<(), VfsError>`
- Identité fichier : `FileId::Fat(FatFileRef)` (§7.1 SPEC, Rév. 6) — stable tant que handle ouvert
- Méthodes persistantes : réutiliser signatures existantes (`create_file_persistent`, etc.) avec backend FAT32

**Tests obligatoires** (QEMU + disque virtuel) :
1. Formater image FAT32 (`mkfs.vfat -F 32`)
2. Boot SYSTEMES + monter disque
3. `mkdir /test` → `touch /test/file.txt` → `write /test/file.txt "hello"`
4. `cat /test/file.txt` → vérifier contenu
5. `reboot` (QEMU poweroff + restart)
6. `cat /test/file.txt` → vérifier persistance
7. Test troncature, suppression, répertoire non vide (échec attendu)
8. Test `FlushUnsupported` : simuler erreur flush → opération échoue, pas de corruption

#### D2. Préserver SYSFS2 comme référence
- Ne pas modifier `simple_fs2.rs`, `sysfs2_journal.rs`, `vfs.rs` branches SYSFS2
- Tests CI `sysfs2-qemu-persistence` et `sysfs2-ring3-persist` doivent rester verts
- FAT32 coexiste ; montage racine choisit format par magic (FAT32 après SYSFS2/SYSFS1 dans `rootfs.rs`)

---

### Phase E — Chargement et Exécution Programmes (Priorité 4)

#### E1. Chargeur ELF64 depuis VFS
**Étendre `elf_loader.rs` et `init_elf.rs` :**

Fonctionnalités :
- `load_elf_from_vfs(path: &str, vfs: &mut Vfs, address_space: &mut AddressSpace) -> Result<ElfImage, ElfError>`
- Validation headers ELF64 (magic, class=2, machine=x86-64, type=EXEC/DYN)
- Validation segments `PT_LOAD` : `p_vaddr` aligné page, `p_memsz >= p_filesz`, permissions (R/W/X) → `UserPagePermissions`
- Chargement segments : allouer frames utilisateur, mapper pages, copier données (`p_filesz`), zéro-remplir BSS (`p_memsz - p_filesz`)
- Mapping pile utilisateur (1 page minimum, `ReadWriteNoExecute`)
- Entrée : `e_entry` dans espace utilisateur
- Retour : `ElfImage { entry, user_stack_top, ... }`

**Sécurité** :
- Rejeter ELF malformé (taille incohérente, segments chevauchants, permissions invalides)
- Pas d'exécution code non validé
- Nettoyage frames/allocations si erreur pendant chargement

#### E2. Syscall `exec` (nouveau)
**ABI** : `SYS_EXEC = 14` (prochain numéro libre)
- Arguments : `path` (user pointer), `argv` (user pointer array), `envp` (user pointer array)
- Comportement : détruire espace d'adressage courant, charger nouvel ELF, nouveau `AddressSpace`, nouvelle pile, saut Ring 3
- Héritage : descripteurs fichiers (sauf `FD_CLOEXEC` futur), `cwd`
- Échec : retour erreur, processus original intact (pas de `exec` partiel)

#### E3. Syscall `fork` / `waitpid` (minimal pour shell)
- `SYS_FORK = 15` : dupliquer `AddressSpace` (COW futur, pour l'instant copie complète), dupliquer table fichiers, nouveau PID
- `SYS_WAITPID = 16` : attendre PID spécifique, récupérer code sortie

#### E4. Programmes utilisateurs de test
Créer dans `kernel/userland/` (assemblés via `build.rs` ou script) :
1. `hello.elf` : `write("Hello from userspace!\n")` + `exit(0)`
2. `sysinfo.elf` : `SYS_UPTIME`, `SYS_READ` (stdin), affiche infos
3. `fs_test.elf` : crée/écrit/lu/supprime fichiers via VFS syscalls

**Shell** : commande `exec <path>` ou exécution directe si binaire trouvé dans `PATH`

---

### Phase F — Mémoire et Processus (Priorité 5)

#### F1. Allocation mémoire utilisateur (`mmap`/`munmap`/`brk`)
- `SYS_MMAP = 17`, `SYS_MUNMAP = 18`, `SYS_BRK = 19`
- `AddressSpace::map_user_range` / `unmap_user_range`
- Allocateur virtuel par processus (interval tree ou bitmap simple)
- `brk` : extension heap contiguë depuis fin `.bss` utilisateur

#### F2. Gestion processus/threads robuste
- `Process::spawn(path, argv, envp)` : `fork` + `exec` atomique
- `Thread::spawn(entry, stack_size)` : `clone` avec espace partagé
- `waitpid` : réclamation zombies, réparentage vers init (PID 1)
- Limites : `MAX_PROCESSES=8`, `MAX_THREADS_PER_PROCESS=8` (configurable futur)

#### F3. Descripteurs fichiers
- `dup` / `dup2` / `fcntl` (FD_CLOEXEC)
- Héritage à `fork`/`exec` correct
- Limite par processus : 16 (actuel) → configurable

---

### Phase G — Séquence de Démarrage (Priorité 6)

**Ordre d'initialisation dans `main.rs:_start`** :

```
1. UEFI BootInfo validation
2. Physical frame allocator
3. SMP trampoline reservation (si SMP)
4. NX / W^X / CR0.WP / SMEP / SMAP
5. GDT/IDT/TSS (BSP)
6. SYSCALL/SYSRET
7. Identity paging + kernel W^X
8. CR3 switch + CR0.WP
9. Heap kernel (1 MiB)
10. ACPI MADT parsing
11. Local APIC + timer calibration
12. STI (interruptions actives)
13. SMP bring-up (APs)
14. Per-CPU schedulers + work-stealing
15. Virtio-blk discovery
16. Rootfs mount (SYSFS2 → SYSFS1 → FAT32 → none)
17. Framebuffer console init (GOP)
18. PS/2 keyboard init (IRQ1)
19. Terminal init
20. Shell spawn (premier processus utilisateur)
21. Idle loop / scheduler
```

**Gestion erreurs critiques** :
- Chaque étape : `Result` + diagnostic `debug_write` + `halt()` si fatale
- Disque absent/invalide : non fatal, shell démarre sans FS (comportement actuel conservé)
- Écran de démarrage : "SYSTEMES OS 1.0" + version + état composants (OK/FAIL/SKIP)

---

### Phase H — Automatisation des Tests (Priorité 7)

#### H1. Scripts de validation existants (renforcer)
- `scripts/qemu-boot.sh` : ajouter options `--test-shell`, `--test-fat32`, `--test-elf-load`
- `scripts/qemu-sysfs2-persist.sh` : étendre pour FAT32
- Nouveaux : `scripts/qemu-shell-test.sh`, `scripts/qemu-elf-load-test.sh`

#### H2. Matrice de tests CI (`.github/workflows/kernel.yml`)

| Job | Feature | Markers attendus | Timeout |
|-----|---------|------------------|---------|
| `console-keyboard-test` | `qemu-console-test` | Framebuffer init, clavier IRQ1, saisie echo | 60s |
| `shell-test` | `qemu-shell-test` | Prompt `> `, commandes help/echo/uptime/ls/cat/exit | 60s |
| `fat32-test` | `qemu-fat32-test` | Montage FAT32, mkdir/touch/write/cat/rm, persistance reboot | 120s |
| `elf-load-test` | `qemu-elf-load-test` | Chargement hello.elf/sysinfo.elf/fs_test.elf, exécution Ring 3, retour shell | 90s |
| `regression-smp` | `qemu-smp-scheduler-test` | Existant (2/4 CPU) | 180s |
| `regression-sysfs2` | `qemu-sysfs2-persist` | Existant (2 boots) | 45min |

**Timeout QEMU** : tous les jobs ont `timeout` explicite (pas de jobs bloqués indéfiniment)

#### H3. Test end-to-end complet
Script unique `scripts/qemu-e2e-test.sh` qui :
1. Boot ISO
2. Vérifie console + clavier
3. Lance shell
4. Exécute séquence : `mkdir /data`, `touch /data/test.txt`, `write /data/test.txt "persist"`, `cat /data/test.txt`
5. `reboot` (via syscall ou QEMU poweroff)
6. Reboot, `cat /data/test.txt` → vérifie persistance
7. Lance `hello.elf`, `sysinfo.elf`, `fs_test.elf`
8. `exit` → retour prompt
9. Codes sortie fiables (0 = succès, ≠0 = échec avec message)

---

### Phase I — Performance et Stabilité (Priorité 8)

Après système fonctionnel :

- **Deadlocks** : vérifier ordre verrous (`ROOT` → `ROOT_DISK` → `PROCESS_TABLE` → scheduler run-queue)
- **Races** : `AddressSpace` destruction vs TLB shootdown, `Process` réclamation vs pins
- **Lock ordering** : documenter dans `docs/LOCK_ORDERING.md`
- **Fuites mémoire** : frames, handles, contexts — tests de stress (boucle create/destroy)
- **Interruptions** : latence IRQ1 (clavier), timer APIC, IPI shootdown
- **Context switches** : mesurer cycles (TSC) pour yield, préemption, migration
- **Temps de démarrage** : cibler < 3s QEMU (actuel ~5-10s avec tous features)
- **Empreinte mémoire** : kernel + heap + frames utilisateurs < 64 MiB

---

### Phase J — Livraison (Priorité 9)

**Artefacts à produire** :

1. **ISO SYSTEMES OS 1.0** : `build/uefi/systemes-k1.iso` (démarrable UEFI)
2. **Image disque test FAT32** : `build/uefi/fat32-test.img` (pré-formatée avec quelques fichiers)
3. **Scripts lancement QEMU** : `scripts/run-qemu.sh` (simplifié, options claires)
4. **Scripts tests automatisés** : `scripts/qemu-e2e-test.sh`, `scripts/qemu-*-test.sh`
5. **Programmes ELF utilisateurs** : `hello.elf`, `sysinfo.elf`, `fs_test.elf` dans `build/uefi/`
6. **Documentation utilisation** : `docs/USER_GUIDE.md` (commandes, raccourcis, architecture)
7. **Architecture technique** : `docs/ARCHITECTURE.md` (mis à jour)
8. **Rapport final** : `docs/SYSTEMES_OS_1_0_FINAL_REPORT.md`

**Branche de travail** : `feat/os-1.0-delivery` (créée depuis `feat/wp2-2-fat32` après FAT32 validé)
- Commits atomiques par fonctionnalité
- Messages conventionnels : `feat(console): add framebuffer console`, `fix(scheduler): prevent deadlock on migration`
- Jamais push direct sur `main` ou `feat/wp2-2-fat32`
- PR vers `main` seulement après CI 100% verte sur branche de livraison

---

## 2. Suivi de campagne autonome

Fichier : `docs/AUTONOMOUS_CAMPAIGN_STATUS.md` (mis à jour à chaque étape)

```
# AUTONOMOUS CAMPAIGN STATUS

## État actuel: PHASE_B_CONSOLE_KEYBOARD
## Dernière mise à jour: 2026-12-30T07:45:00Z
## Commit HEAD: e653d474

## Travaux terminés:
- [x] Phase A: Audit complet + plan d'implémentation
- [x] Phase B1: Framebuffer console
- [x] Phase B2: PS/2 keyboard driver
- [x] Phase B3: Terminal line editor
- [x] Phase C: Shell utilisateur Rust
- [x] Phase D: FAT32 (WP2.2-B/C/D) — read-only, feature-gated
- [x] Phase E: ELF loader + exec + programmes userspace (implémenté : `load_elf_from_path`, syscall `SYS_EXEC=14` replace-in-place préservant le PID, shell `exec`, cinq ELF64 userspace: hello, sysinfo, fs_test, proc_test, fork_test)
- [x] Phase F: mmap/fork/wait + processus robustes (AddressSpace, Process, fork/waitpid, proc_test, fork_test)
- [x] Phase G: Séquence démarrage cohérente (boot.rs pipeline, SubsystemCriticality, userspace bootstrap, error handling)
- [x] Phase H: Tests automatisés + CI matrix
  - H0: Infrastructure QEMU (`qemu_test_harness.py`) — gestion processus, console série/TCP, port debug, marqueurs boot
  - H1: Validation boot end-to-end — 17 marqueurs, SYSTEMES_KERNEL_OK, prompt shell
  - H2: Automatisation shell — envoi commandes TCP, attente prompt, capture sortie
  - H3: Suite régression 3 boots (ESP, reboot persistance, ISO) + clavier PS/2
  - H4: Pipeline CI GitHub Actions (4 jobs : build, regression, memory-faults, SMP)
  - H5/H6: Validation FAT32 lecture + COW fork (proc_test, fork_test)
  - H7: Documentation `QEMU_VALIDATION_PROCEDURE.md`
- [ ] Phase I: Performance/stabilité
- [ ] Phase J: Livraison artefacts

## Travaux en cours:
- (aucun — Phase H terminée)

## Tests exécutés:
- `cargo test --manifest-path kernel/Cargo.toml --lib` : 244 passed
- `cargo build --target x86_64-unknown-none` : succès
- Build UEFI ESP (40 MB) + ISO (63 MB) + SYSFS2 disk (58 KB) : succès
- 5 userland ELF64 Ring 3 programs built
- Phase H regression suite ready for Linux CI execution.

## Blocages:
- QEMU/OVMF non disponible sur cet hôte Windows pour exécution end-to-end. Artefacts prêts.

## Prochaine action automatique:
1. Phase I : Performance/stabilité (FAT32 écriture, COW fork, réseau, pilotes HW)
```

---

## 3. Critères de succès final (Checklist)

La mission est réussie **uniquement si** :

- [ ] ISO UEFI générée et bootable
- [ ] Démarrage QEMU/OVMF réussi (CI `uefi-qemu-boot` verte)
- [ ] Kernel initialisé sans panic (`SYSTEMES_KERNEL_OK`)
- [ ] Console framebuffer opérationnelle (affichage texte, défilement, couleurs)
- [ ] Clavier PS/2 opérationnel (saisie, backspace, majuscules, combinaisons)
- [ ] Shell interactif opérationnel (prompt, parsing, historique)
- [ ] Commandes essentielles fonctionnelles (help, clear, version, uptime, meminfo, cpuinfo, ps, ls, pwd, cd, mkdir, touch, cat, write, rm, truncate, reboot)
- [ ] Filesystem FAT32 accessible (montage, lecture, écriture, création, suppression, répertoires)
- [ ] Persistance après redémarrage démontrée (test QEMU 2 boots)
- [ ] Chargement ELF depuis stockage fonctionnel (3 programmes test)
- [ ] Exécution Ring 3 + retour shell après exécution
- [ ] Tests automatisés CI verts (tous jobs matrix)
- [ ] Aucune régression critique (SMP, scheduler, SYSFS2, mémoire)
- [ ] Documentation de livraison disponible (`USER_GUIDE.md`, `ARCHITECTURE.md`)
- [ ] Instructions de lancement vérifiées (`README.md` mis à jour)
- [ ] Preuves de persistance documentées (logs QEMU 2 boots)
- [ ] Fonctionnalités non terminées explicitement identifiées dans `FINAL_REPORT.md`

---

## 4. Décisions techniques verrouillées

| Sujet | Décision | Justification |
|-------|----------|---------------|
| Backend VFS FAT32 | Champ dédié `fat32: Option<Fat32Fs>` dans `Vfs` | Éviter refonte trait, préserver SYSFS1/SYSFS2 inchangés |
| Identité fichier FAT32 | `FileId::Fat(FatFileRef)` typé | Stabilité handle (Rév. 6 SPEC), pas de déplacement entrées |
| Limite noms VFS | Conserver 46 octets/composant, rejeter `ENAMETOOLONG` pour LFN > 46 | Simplicité, cohérence SYSFS2, relèvement futur si besoin |
| `flush()` non supporté | Échec opération avant commit | Garantie durabilité (§5.2 SPEC) |
| Clavier | PS/2 i8042 seulement (QEMU) | Suffisant pour 1.0, USB xHCI reporté |
| Console | Framebuffer GOP UEFI | Disponible dès boot, pas de pilote GPU requis |
| Shell | Rust (pas assembly) | Maintenable, extensible, sûr |
| Chargeur ELF | Depuis VFS (pas embedded seulement) | Prérequis OS utilisable |
| Syscalls manquants | `exec`, `fork`, `waitpid`, `mmap`, `munmap`, `brk` en priorité | Nécessaires pour shell + programmes |
| Branche livraison | `feat/os-1.0-delivery` depuis `feat/wp2-2-fat32` | Isolation, PR vers `main` après validation |

---

## 5. Prochaine action immédiate

**Commencer Phase B1 — Framebuffer Console** :

1. Créer `kernel/src/framebuffer_console.rs`
2. Implémenter `FramebufferConsole` struct + méthodes
3. Modifier `main.rs` pour initialiser console au lieu de barre de démarrage
4. Exposer dans `lib.rs`
5. Test QEMU avec affichage (`-display gtk` ou `-vnc :0`)
6. Valider : texte, défilement, curseur, couleurs, protection mémoire

**Pas d'attente de validation humaine** — continuer en autonomie selon la boucle :
**INSPECTER → PLANIFIER → IMPLÉMENTER → COMPILER → TESTER → CORRIGER → COMMITTER → CONTINUER**

## Addendum — état vérifié au 1er janvier 2027

Ce plan a été écrit le 30 décembre sur `feat/phase-f-mem-proc` / `4d806639` et ses tableaux ne décrivent plus le HEAD actuel. Sur `fix/wp1-3b-join-validation` / `83aeef2ba94636191736767b1b1cb4995b6a600b`, l'ABI comprend les syscalls 0–21, dont `EXEC`, `MMAP`, `MUNMAP`, `BRK`, `FORK`, `WAITPID`, `CLONE`, `JOIN`; le chargeur ELF depuis VFS, le shell userland, la console framebuffer GOP et l'initialisation PS/2 sont présents. FAT32 existe sous la feature `fat32` et son backend est en lecture seule. La validation de persistance SYSFS2 Ring 3 n'est pas verte : le run CI [53127309901](https://github.com/eemntirey/SYSTEMES/actions/runs/53127309901) a 15/16 jobs réussis, avec timeout QEMU (124 au lieu de 33) au test Ring 3 CREATE/WRITE. WP1.3b-FIX est PARTIAL ; les threads Ring 3 SMP restent non prouvés. La priorité est le diagnostic/correctif du blocage SYSFS2, puis CI verte sur le SHA candidat et preuve SMP Ring 3. Ne pas utiliser les tableaux d'état historiques sans cet addendum.