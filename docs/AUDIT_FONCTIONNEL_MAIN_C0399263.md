# Audit fonctionnel de `main` — SHA `c0399263`

Date : 2026-12-26  
Dépôt : `eemntirey/SYSTEMES`  
Branche de référence : `main`  
SHA de référence : `c03992630e215c47d39390ea2c6a5a032ecf2f1c` (après consolidation WP1.5b SYSFS2, PR #128 + #129 fusionnées)  
CI de référence : runs #808 (16/16 vert sur `cf89c624`) et #809 (16/16 vert sur `5f7c5e6b`)  
Preuves locales : `cargo test --all-features` = 204/204 ; `cargo check --target x86_64-unknown-none` OK ; build release OK ; QEMU local (conteneur) 5/5 sur le harnais Ring 3.

Cet audit met à jour la matrice des écarts de `docs/SYSTEMES_WINDOWS_FUNCTIONAL_GAP_AUDIT.md` à la lumière de ce que la consolidation WP1.5b vient de livrer. Il ne réécrit pas l'audit existant : il en extrait les lignes dont le statut change, identifie les lacunes réellement restantes, et propose le prochain Work Package.

---

## 1. Ce que WP1.5b SYSFS2 a fait basculer

| Domaine | Référence audit | Avant (main = f8e895de) | Après (main = c0399263) | Preuve |
|---|---|---|---|---|
| VFS inscriptible | 2.1 | VFS read-only uniquement | create/write/mkdir/unlink/truncate sur SYSFS2 (aucun `rename` ni `stat` : ces opérations n'existent dans aucune backend) | `kernel/src/vfs.rs`, `simple_fs2.rs`, `rootfs.rs`, tests VFS persist |
| Journal redo + flush | 2.3 (base) | Absent | Journal redo borné, barrières de flush, récupération idempotente, matrice crash | `kernel/src/sysfs2_journal.rs`, tests `sysfs2_journal::tests` |
| Persistance deux boots | 2.1 / 2.3 | Non démontrée | Deux boots QEMU réutilisant le même disque virtio-blk, marqueurs OK | `scripts/qemu-sysfs2-persist.sh`, `qemu-sysfs2-ring3-persist.sh` |
| ABI syscall | 1.4 / P11 | Syscalls 0–8 | Syscalls 0–13 (ajout CREATE, MKDIR, UNLINK, RMDIR, TRUNCATE) | `kernel/src/syscall.rs` |
| errno stable | P16 | Partiel | 15 constantes errno (lignes 29-43) ; `map_vfs_error` couvre les 15 variantes de `VfsError` (13 constantes distinctes) | `kernel/src/syscall.rs` (lignes 29-43, 95-110) |

**Effet net sur la matrice :** l'écart **2.1 (VFS inscriptible)** passe de `MISSING` à `IMPLEMENTED` (sur SYSFS2). L'écart **2.3 (durabilité)** débloque partiellement car le journal redo et les barrières de flush sont présents, mais le test d'arrêt brutal (poweroff → reboot → relecture) reste à faire sur FAT32.

---

## 2. Matrice des écarts — statuts à `c0399263`

Seules les lignes dont le statut évolue ou qui sont des candidats directs au prochain WP sont listées. L'original reste dans `docs/SYSTEMES_WINDOWS_FUNCTIONAL_GAP_AUDIT.md`.

### 2.1 Démarrage, noyau, mémoire, protection

| ID | Fonction | Statut à c0399263 | Commentaire |
|---|---|---|---|
| B01 | Démarrage UEFI x64 | `IMPLEMENTED` | Chargeur UEFI + noyau, boot QEMU/OVMF, marqueurs UEFI_ENTRY / EXIT_BOOT_SERVICES |
| B04 | GDT, TSS, piles IST | `IMPLEMENTED` | TSS TR=0x18, RSP0/IST1/IST2/IST3, IDT 0..31 |
| B07 | NX, W^X, CR0.WP | `IMPLEMENTED` | Scénarios négatifs QEMU (NX, RX, SMAP, SMEP) |
| B09 | SMP : démarrage des AP | `IMPLEMENTED` | Trampoline INIT/SIPI, 3 AP vérifiés à `-smp 4` |
| B11 | Ordonnanceur multicœur | `PARTIAL` | Runqueues + work-stealing, migration noyau prouvée ; migration Ring 3 CPU-affine au BSP |
| B12 | Shootdown TLB distant | `PARTIAL` | IPI/ACK distant prouvé (PR #103) ; invalidation d'une traduction Ring 3 active sur AP non encore démontrée (WP1.1b) |
| B14 | Gestion énergie / veille | `MISSING` | Aucun cycle ACPI S-state |

### 2.2 Processus, threads, ABI utilisateur

| ID | Fonction | Statut à c0399263 | Commentaire |
|---|---|---|---|
| P01 | Exécution Ring 3 | `IMPLEMENTED` | Transition CPL3, espace utilisateur, ELF intégré |
| P02 | Création/terminaison tâches Ring 3 | `IMPLEMENTED` | `Process` propriétaire, reaper différé, terminaison non-retournante (PR #101) |
| P04 | Processus multiples persistants | `PARTIAL` | Jusqu'à 8 processus, tables de fichiers par processus ; pas de lancement depuis disque |
| P05 | `fork` | `MISSING` | Aucun syscall fork |
| P06 | `exec` | `PARTIAL` | ELF intégré en mémoire ; pas de chargement ELF depuis VFS |
| P07 | `waitpid` | `MISSING` | Aucun syscall d'attente |
| P08 | Threads utilisateur / `clone` | `MISSING` | Pas d'API threads utilisateur complète |
| P11 | Appels système | `PARTIAL` | 14 syscalls (0–13) avec errno ; pas POSIX, pas de libc |
| P12 | `mmap`/`munmap`/`brk` | `MISSING` | Aucun dispatch |
| P13 | IPC : pipe, dup, ioctl | `MISSING` | Aucun dispatch |
| P15 | `chdir`/`getcwd` | `MISSING` | Chemins absolus uniquement |

### 2.3 Stockage, systèmes de fichiers, périphériques de bloc

| ID | Fonction | Statut à c0399263 | Commentaire |
|---|---|---|---|
| S01 | Pilote de disque | `PARTIAL` | Virtio-blk PCI legacy/transitional, lecture DMA synchrone + écriture |
| S02 | VFS | `IMPLEMENTED` (SYSFS2) | Montage unique SYSFS2, open/read/close/readdir + opérations persistantes |
| S03 | Création de fichiers | `IMPLEMENTED` (SYSFS2) | `SYS_CREATE` via `rootfs::create_sysfs2_file` |
| S04 | Écriture de fichiers | `IMPLEMENTED` (SYSFS2) | `SYS_WRITE` persistant via VFS + journal redo |
| S05 | Répertoires modifiables | `IMPLEMENTED` (SYSFS2) | `SYS_MKDIR` / `SYS_UNLINK` / `SYS_RMDIR` |
| S06 | FAT32 lecture/écriture | `MISSING` | **Aucun pilote FAT32. Maintenant débloqué par S02–S05.** |
| S08 | Flush / fsync / barrières | `PARTIAL` | Barrières de flush dans le journal SYSFS2 ; pas d'API fsync utilisateur |
| S09 | Persistance après reboot | `PARTIAL` (SYSFS2) | Démontrée sur SYSFS2 via QEMU deux boots ; pas sur FAT32 |
| S10 | tmpfs | `MISSING` | PR #83 ouverte, non fusionnée |
| S11 | devfs | `MISSING` | PR #83 ouverte, non fusionnée |

### 2.4 Pilotes et matériel PC

| ID | Fonction | Statut à c0399263 | Commentaire |
|---|---|---|---|
| D05 | Clavier PS/2 | `MISSING` | `kernel/src/keyboard.rs` = stub de 22 lignes (`poll` retourne 0) |
| D08 | Framebuffer GOP | `NOT_VERIFIED` | Adresse framebuffer transmise par UEFI ; pas de pilote framebuffer natif |
| D12 | Compatibilité PC physique | `NOT_VERIFIED` | Preuves QEMU/OVMF uniquement |

### 2.5 Réseau, graphique, écosystème

Tous les IDs N01–N06, G01–G08, E01–E14 restent `MISSING` ou `PARTIAL` (inchangés par WP1.5b).

---

## 3. Lacunes réellement restantes (candidats au prochain WP)

Après consolidation WP1.5b, le socle stockage est en place : VFS inscriptible sur SYSFS2, journal redo, persistance deux boots, backend virtio-blk. Les écarts qui en dépendent directement et qui sont maintenant **débloqués** :

| Ordre | Écart | Dépend de | Pourquoi maintenant |
|---|---|---|---|
| 2.2 | FAT32 lecture/écriture | 2.1 (VFS inscriptible) | VFS écriture + backend bloc + journal sont livrés ; FAT32 est le prochain système de fichiers durable compatible PC |
| 2.3 | Durabilité (flush/fsync, arrêt brutal) | 2.2 | Nécessite un système de fichiers cible sur lequel tester fsync |
| 2.4 | tmpfs / devfs | 2.1 | VFS écriture livré ; montages supplémentaires possibles |
| P06 | `exec` (chargement ELF depuis VFS) | 2.1 | VFS lecture/écriture permet de charger un ELF depuis disque |
| D05 | Clavier PS/2 | — | Indépendant ; stub `keyboard.rs` à remplacer par un pilote IRQ1/8042 |

---

## 4. Recommandation : prochain Work Package = **WP 2.2 — FAT32 lecture/écriture**

**Raisonnement :** c'est la tranche fonctionnelle du noyau la plus cohérente immédiatement après SYSFS2. Elle réutilise directement :
- le backend bloc `virtio_blk.rs` (lecture/écriture DMA),
- le journal redo `sysfs2_journal.rs` (**modèle d'ordre d'écriture et de barrières uniquement** — jamais réutilisé comme journal FAT32 : FAT32 n'a pas de journal, cf. `docs/WP2_2A_FAT32_SPEC.md` §5),
- le VFS `vfs.rs` (montage, open, read, write, close, répertoire),
- le dispatcher syscall existant (SYS_CREATE, SYS_WRITE, SYS_READ, etc.).

Elle comble l'écart bloquant **S06** ("aucun pilote FAT32 RW") et ouvre la voie à **S09** (persistance FAT32 après reboot) et **S08** (fsync sur FAT32).

**Résultat vérifiable attendu :**
- Pilote FAT32 : lecture de secteur, interprétation du BS/FAT/répertoire, écriture de fichier et création de répertoire.
- Montage FAT32 via le VFS, `SYS_OPEN`/`SYS_WRITE`/`SYS_READ`/`SYS_CLOSE` sur un fichier FAT32.
- Test QEMU : écrire un fichier sur disque virtio-blk formaté FAT32, arrêter QEMU, redémarrer, relire le fichier et vérifier son contenu (persistance après reboot).
- CI entière verte sur le SHA exact du PR ; pas de régression sur les 16 jobs obligatoires.

**Dépendances :** aucune nouvelle (repose sur WP1.5b livré). Indépendant de P06 (`exec`) et D05 (clavier) qui peuvent être traités en parallèle dans des PR ciblées.

---

## 5. Consignes de nettoyage (à ne pas mélanger à ce WP)

- Les PR #121–#127 restent ouvertes (traçabilité de la chaîne d'intégration).
- Les scripts `build/repro-*.sh` restent conservés (reproduction des incidents QEMU documentés).
- `.gitattributes` (fin de ligne CRLF/LF) est traité comme un chantier d'hygiène séparé, hors périmètre de ce WP.

---

## 6. Preuves de référence conservées

- Rapport de consolidation : `docs/CONSOLIDATION_FINAL_REPORT.md`
- Audit de branche : `docs/CONSOLIDATION_BRANCH_AUDIT.md`
- Audit des écarts Windows (base) : `docs/SYSTEMES_WINDOWS_FUNCTIONAL_GAP_AUDIT.md`
- Plan de développement : `docs/PLAN_PROCHAINE_ETAPE.md`
- Conception SYSFS2 : `docs/WP1_5B_SYSFS2_DESIGN.md`
- ABI syscall : `docs/SYSCALL_ABI.md`
