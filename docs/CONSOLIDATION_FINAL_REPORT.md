# Rapport final de consolidation — SYSTEMES

Date : 2026-12-26  
Dépôt : `eemntirey/SYSTEMES`  
Branche cible : `main`  
Branche d'intégration : `integration/systemes-main-consolidation`

## 1. Références SHA

| Référence | SHA | Rôle |
|---|---|---|
| `main` / `origin/main` initial | `f8e895de045b87671b0d971e32ec4a691a372061` | Merge de la PR #120 (`feat/wp1-5a-per-process-file-descriptors`) ; point de départ exact de la consolidation |
| Merge de la chaîne WP1.5b (#121–#127) | `cd77ee13f10f8d789d25e4c22fa9ca1f70ba112c` | Diff vide vs `origin/feat/wp1-5b-r5-ring3-file-lifecycle` (`72eb1692`) |
| Correctif défaut bloquant PR #127 | `b3e6a0ff4d5304b865d679eed7acc4a28a97318c` | Déplacement du buffer `SYS_READ` hors des slots de résultats Ring 3 + tests de layout |
| SHA de code validé par la CI complète | `50c21a91144448fc24044070defb90cf28f8a124` | Run GitHub Actions `#51912813837` : **16/16 jobs `success`** |

> Note : le commit qui ajoute ce rapport ne modifie que `docs/CONSOLIDATION_FINAL_REPORT.md` (aucun changement de code). Grâce au déclencheur `integration/**` ajouté dans `.github/workflows/kernel.yml`, la CI s'exécute automatiquement sur le SHA final exact de la PR. `main` n'a jamais été modifié directement.

## 2. Branches examinées

Les 131 branches distantes (`git ls-remote --heads origin`) ont été inventoriées dans `docs/CONSOLIDATION_BRANCH_AUDIT.md`, avec un contrôle direct des diffs (`merge-base origin/main..branch`) et des fichiers présents dans `kernel/src` pour les branches historiques et ouvertes.

### Chaîne WP1.5b intégrée (dans l'ordre de ses dépendances)

| PR | Branche | SHA tête source | Merge d'intégration | Décision |
|---|---|---|---|---|
| #120 | `feat/wp1-5a-per-process-file-descriptors` | `68af5ec6d156130664c2c4b31627054615570501` | déjà dans `main` (`f8e895de`) | A — non réintroduite |
| #121 | `feat/wp1-5b-writable-sysfs` | `66634da90597e87d57cb35f185d3dfa51078e928` | `e4e2b4b4` | B — intégrée |
| #122 | `feat/wp1-5b-r1-crash-matrix` | `d629d59c2a40ab6d741ef3130029d5b20354d009` | `128471db` | B — intégrée |
| #123 | `feat/wp1-5b-r2-volume-serialization` | `8b8319d5f77b2a8764cb5d3b24c23528e978e57e` | `07c6a823` | B — intégrée |
| #124 | `feat/wp1-5b-r3-atomic-recovery` | `5cfc4101ec13e1f37c9255e8b852fb45e0048646` | `a7b5001a` | B — intégrée |
| #125 | `feat/wp1-5b-r4-vfs-ring3` | `fa8989d94be826435139b1c93f06b613d8819bc5` | `1120238c` | B — intégrée |
| #126 | `feat/wp1-5b-r4e-ring3-qemu-persistence` | `ef29557d2c31d3e6b8c06438e9e58532580d13c9` | `4b322e92` | B — intégrée |
| #127 | `feat/wp1-5b-r5-ring3-file-lifecycle` | `72eb1692d7edab4c24a5dc28a0133a157295501a` | `cd77ee13` + correctifs `639b44ae`, `b3e6a0ff` | C — corrigée et validée |

Aucune branche source n'a été supprimée ni réécrite.

## 3. Fonctionnalités récupérées

1. **Système de fichiers SYSFS2** (`kernel/src/simple_fs2.rs`) : format on-disk, validation complète du graphe d'inodes/bitmaps/extents, création, écriture, troncature (réduction et extension remplies de zéros), suppression de fichiers et répertoires vides.
2. **Backend disque et journal redo borné** (`kernel/src/sysfs2_disk.rs`, `kernel/src/sysfs2_journal.rs`, `kernel/src/virtio_blk.rs`) : contrat `SectorDevice`, capacité validée virtio-blk, journal redo avec barrières de flush, récupération idempotente, sérialisation des transactions, matrice complète de crash (écritures et flush).
3. **Intégration VFS et rootfs** (`kernel/src/vfs.rs`, `kernel/src/rootfs.rs`) : montage SYSFS2 avec récupération au boot, lecture/readdir, opérations persistantes `create_file_persistent`, `create_dir_persistent`, `write_persistent`, `truncate_file_persistent`, `remove_file_persistent`, `remove_empty_dir_persistent`, protection `EBUSY` tant qu'un handle est ouvert.
4. **Surface syscall Ring 3** (`kernel/src/syscall.rs`, `docs/SYSCALL_ABI.md`) — numéros vérifiés directement dans `kernel/src/syscall.rs` :
   - `SYS_WRITE` = `1`
   - `SYS_READ` = `2`
   - `SYS_OPEN` = `6`
   - `SYS_CLOSE` = `7`
   - `SYS_READDIR` = `8`
   - `SYS_CREATE` = `9`
   - `SYS_MKDIR` = `10`
   - `SYS_UNLINK` = `11`
   - `SYS_RMDIR` = `12`
   - `SYS_TRUNCATE` = `13`
5. **Harnais QEMU et scripts de persistance** (`kernel/src/sysfs2_persist_qemu.rs`, `kernel/src/sysfs2_ring3_test.rs`, `scripts/make-sysfs2.py`, `scripts/qemu-sysfs2-persist.sh`, `scripts/qemu-sysfs2-ring3-persist.sh`) : validation sur deux démarrages indépendants réutilisant exactement le même disque virtio-blk.
6. **CI intégration** (`.github/workflows/kernel.yml`) : ajout minimal de `'integration/**'` dans `on.push.branches` pour exécuter l'ensemble des 16 jobs obligatoires sur les branches d'intégration.
7. **Documentation** (`docs/WP1_5B_SYSFS2_DESIGN.md`, `docs/SYSCALL_ABI.md`, `docs/CONSOLIDATION_BRANCH_AUDIT.md`, `docs/CONSOLIDATION_FINAL_REPORT.md`).

## 4. Analyse et résolution du défaut bloquant PR #127

**Symptôme :** `SYSTEMES_KERNEL_FAIL: Ring 3 partial truncate content mismatch` (`SYS_READ` retournait 3 octets, mais le contenu observé ne correspondait pas à `b"abc"`).

**Analyse vérifiée :**
1. **Avant troncature :** `SYS_WRITE` écrit `b"abcdefgh"` (8 octets) ; le test hôte `vfs.rs` (`639b44ae`) relit `b"abcdefgh"` et vérifie `inode.size == 8`.
2. **Après troncature à 3 :** `inode.size == 3`, l'extent `(first_block, block_count)` est inchangé, et la lecture directe retourne `b"abc"`.
3. **Après fermeture et réouverture :** `vfs.read` retourne `Ok(3)` avec `b"abc"`.
4. **Cause racine (première divergence) :** dans `kernel/src/sysfs2_ring3_test.rs`, le programme Ring 3 lisait `/work/tmp.txt` dans la pile utilisateur à `RSP - 128`. Un appel ultérieur `SYS_CREATE /lifecycle.txt` écrivait son résultat (`0`) via `emit_store_rax(..., 0x80)`, converti en déplacement signé `-128` (`RSP - 128`), écrasant les octets `b"abc"` avant le snapshot noyau.
5. **Correctif (`b3e6a0ff`) :**
   - ajout de `LIFECYCLE_PRIMARY_READ_BUFFER_DISTANCE = 512` ;
   - déplacement du buffer primaire `SYS_READ` à `RSP - 512` (hors de la plage des slots `RSP - 8 .. RSP - 192`) dans le programme Ring 3 et dans la lecture snapshot noyau ;
   - ajout de deux tests hôtes de non-chevauchement (`lifecycle_write_program_does_not_store_over_the_read_buffer`, `lifecycle_verify_program_does_not_store_over_the_read_buffer`).
6. **Preuve :** `cargo test --all-features` passe (203/203) et le job CI `SYSFS2 QEMU two-boot persistence and redo recovery` passe sur `50c21a91` (run `#51912813837`).

## 5. Modifications exclues et raisons

| Catégorie | Branches représentatives | Classe | Raison |
|---|---|---|---|
| Ancienne application Windows / web | `AttaqueComplet`, `Phase2-Parametres-Natifs`, `Phase3-Services-Windows`, `feat/obsidian-*`, `feat/windows-real-desktop`, `feat/native-task-manager*`, `phase3-native-windows-settings`, `master` | F | Hors périmètre du noyau OS autonome ; conservées sans fusion. |
| Prototypes K2 remplacés | `feat/k2-7-preemptive-kernel-scheduler`, `feat/k2-8-fpu-simd-context`, `feat/k2-9-apic-calibrated-clock`, `feat/k2-10-dynamic-kernel-heap`, `feat/k2-11-smp-foundation` | D | Supplantées par la lignée fusionnée `k2-4`, `k2-5`, `k2-6`, `k2-7`, `k2-7b`, `k2-8`, `k2-9-task-sleep-wakeup-on-tss`, `k2-11-smp-ap-startup`. |
| Doublons / obsolètes P0, P1, t8b | `p0-b-ring3-owner`, `p0-b-ring3-task-reservation` (#93), `chore/remove-uncompiled-sources` (#94), `p1-6d-per-cpu-syscall-entry` (#78), `p1-7a-syscall-entry-contracts` (#84), `test/process-context-contracts` (#82), `audit/announced-process-keyboard-state` (#80), `docs/master-prompt-v2-1-reconcile-pr103` (#108), `p1-shell-launch-syscall-fix`, `t8b-smep-smap-uaccess` (#62) | D | Alias, sous-ensemble ou API remplacée dans `main`. #94 supprimerait `process.rs` actif. |
| Deltas réels hors périmètre WP1.5b | `test/ps2-scancode-decoder` (#81), `k2-ps2-*` / `k2-apic-ioapic-irq-routing` (#26/#28/#30/#33), `t8b-smep-smap-validation` (`terminal.rs`), `feature/p2-writable-vfs-storage` (#83 : `tmpfs.rs`, `devfs.rs`, `block.rs`), `p1-6-user-fault-recovery` (extras #DE/#UD, relance shell) | E | Fonctionnalités distinctes absentes de `main` ; conservées intactes pour des PR dédiées ultérieures. |

## 6. Conflits résolus

La chaîne WP1.5b (`#121–#127`) a été fusionnée dans l'ordre exact de ses dépendances. La vérification `git diff origin/feat/wp1-5b-r5-ring3-file-lifecycle..cd77ee13` est **vide** : aucune divergence ni perte de code n'a été introduite par les fusions.

## 7. Commits de la branche d'intégration (`f8e895de..50c21a91`, first-parent)

- `e4e2b4b4` — Merge WP1.5b SYSFS2 persistence foundation (#121)
- `128471db` — Merge WP1.5b R1 redo crash matrix (#122)
- `07c6a823` — Merge WP1.5b R2 volume transaction serialization (#123)
- `a7b5001a` — Merge WP1.5b R3 atomicity and recovery coverage (#124)
- `1120238c` — Merge WP1.5b R4 SYSFS2 VFS and Ring 3 integration (#125)
- `4b322e92` — Merge WP1.5b R4e Ring 3 QEMU persistence proof (#126)
- `cd77ee13` — Merge WP1.5b R5 file lifecycle for integration validation (#127)
- `639b44ae` — `test(vfs): mirror the Ring 3 partial-truncate sequence in the host lifecycle test`
- `b3e6a0ff` — `fix(test): keep the Ring 3 lifecycle read buffer clear of syscall result slots`
- `adbfb201` — `docs(audit): record branch audit and verified E-class reconciliation`
- `50c21a91` — `ci: run kernel workflow on integration branches`

## 8. Validations locales exécutées

| Commande | Résultat |
|---|---|
| `cargo test --all-features --manifest-path kernel/Cargo.toml` | **PASS** — `203 passed; 0 failed; 0 ignored` (inclut `sysfs2_ring3_test::layout_tests::*`, `vfs::tests::persistent_file_lifecycle_*`, matrice crash `sysfs2_journal::tests::*`) |
| `cargo check --all-features --manifest-path kernel/Cargo.toml --target x86_64-unknown-none` | **PASS** (warnings préexistants uniquement) |
| `cargo rustc --manifest-path kernel/Cargo.toml --release --target x86_64-unknown-none --bin systemes-kernel -- -C relocation-model=static -C link-arg=-Tlinker.ld` | **PASS** |
| Même commande avec `--features qemu-sysfs2-ring3-lifecycle-write-test` | **PASS** |
| Même commande avec `--features qemu-sysfs2-ring3-lifecycle-verify-test` | **PASS** |
| `scripts/make-sysfs2.py` + vérification superbloc/CRC-32 | **PASS** — `33 sectors, 17408 bytes, generation=0, crc=0x3ece32f9` |
| Vérification statique `scripts/qemu-sysfs2-persist.sh` et `scripts/qemu-sysfs2-ring3-persist.sh` | **PASS** — les deux scripts réutilisent un unique fichier disque (`sysfs2-persistent.img` et `sysfs2-ring3.img`) avec `sha256sum` après chaque boot |

*Limite environnement local :* cet hôte Windows ne dispose ni de `gnu-efi`/`ovmf`/`xorriso`/`mtools` ni de `gh` CLI (WSL ne contient que `docker-desktop`). Les builds UEFI et exécutions QEMU/OVMF ont donc été validés sur GitHub Actions (`ubuntu-latest`).

## 9. Résultats CI GitHub Actions — SHA `50c21a91144448fc24044070defb90cf28f8a124`

Run : https://github.com/eemntirey/SYSTEMES/actions/runs/51912813837  
Statut global : **`completed` / `success` (16/16 jobs)**

| Job | Statut | Conclusion | Job ID | Durée UTC |
|---|---|---|---|---|
| `SYSFS2 persistent-disk fixture validation` | completed | success | `160501777287` | 07:02:34 → 07:02:41 |
| `no_std contract tests and x86_64 target check` | completed | success | `160501777286` | 07:02:34 → 07:03:02 |
| `SYSFS2 QEMU two-boot persistence and redo recovery` | completed | success | `160501777301` | 07:02:34 → 07:03:57 |
| `Build UEFI loader and boot kernel in QEMU/OVMF` | completed | success | `160501777076` | 07:02:48 → 07:04:27 |
| `Production boot — userland shell with SYSFS disk` | completed | success | `160501777395` | 07:02:35 → 07:03:58 |
| `Production boot — userland shell without disk` | completed | success | `160501777294` | 07:02:35 → 07:03:58 |
| `SMP application processor bring-up` | completed | success | `160501777306` | 07:02:34 → 07:06:22 |
| `SMP bring-up + BSP scheduler regression` | completed | success | `160501777420` | 07:02:35 → 07:03:26 |
| `Ring 3 schedulable task termination` | completed | success | `160501777354` | 07:02:34 → 07:03:27 |
| `QEMU SMP concurrency matrix (1, 2 and 4 CPUs)` | completed | success | `160501777353` | 07:02:34 → 07:11:58 |
| `QEMU hardware fault — NX execution must fault` | completed | success | `160501777556` | 07:02:41 → 07:04:17 |
| `QEMU hardware fault — RX write must fault` | completed | success | `160501777376` | 07:02:34 → 07:03:38 |
| `QEMU hardware fault — NMI IST2 stack switch` | completed | success | `160501777397` | 07:02:34 → 07:03:47 |
| `QEMU hardware fault — Machine Check IST3 stack switch` | completed | success | `160501777363` | 07:02:34 → 07:03:43 |
| `QEMU hardware fault — SMAP must block supervisor read of a user page` | completed | success | `160501777452` | 07:02:49 → 07:04:20 |
| `QEMU hardware fault — SMEP must block supervisor execution of a user page` | completed | success | `160501777408` | 07:02:44 → 07:04:07 |

## 10. Fonctionnalités incomplètes, limites connues et risques résiduels

1. **Clavier PS/2 / saisie interactive :** `kernel/src/keyboard.rs` reste un stub minimal dans `main`. Le décodeur testable (`test/ps2-scancode-decoder`, PR #81) et la lignée historique `k2-ps2-*` n'ont pas été intégrés dans ce lot.
2. **Systèmes de fichiers additionnels :** `tmpfs.rs`, `devfs.rs` et `block.rs` (PR #83) ainsi que `terminal.rs` (`t8b-smep-smap-validation`) ne font pas partie de `main` ni de cette consolidation.
3. **Warnings de compilation préexistants :**
   - nombreux warnings `unused_unsafe` dans `kernel/src/scheduler.rs` et un dans `address_space.rs` ;
   - `unused_mut` dans `simple_fs2.rs:111` et `vfs.rs:540` ;
   - `dead_code` / `unused_assignments` dans `sysfs2_ring3_test.rs` lors de la compilation des tests hôtes (parce que le module y est inclus pour `layout_tests`).
4. **Fins de ligne Windows (`core.autocrlf`) :** la config Git globale Windows (`true`) et locale (`.git/config`: `false`) peuvent faire apparaître des fichiers LF comme modifiés si `git status` est lancé sans `-c core.autocrlf=false`. Ajouter un `.gitattributes` pourra être traité dans une PR d'hygiène séparée.
5. **Revue humaine et fusion :** la PR vers `main` doit être revue et fusionnée manuellement après vérification que la CI du SHA final est verte.
