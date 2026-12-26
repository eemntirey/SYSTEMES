# Rapport final de consolidation — SYSTEMES

Date : 2026-12-26  
Dépôt : `eemntirey/SYSTEMES`  
Branche cible : `main`  
Branche d'intégration : `integration/systemes-main-consolidation`  
Mise à jour post-fusion : 2026-12-26 — `main` = `cf89c624` (PR #128 fusionnée manuellement), CI post-fusion #808 : 16/16 `success` ; PR documentaire #129, run #809 sur la 1re tête `5f7c5e6b` : 16/16 `success` après 2 relances (incident de la section 9.4)

## 1. Références SHA

| Référence | SHA | Rôle |
|---|---|---|
| `main` / `origin/main` initial | `f8e895de045b87671b0d971e32ec4a691a372061` | Merge de la PR #120 (`feat/wp1-5a-per-process-file-descriptors`) ; point de départ exact de la consolidation |
| Merge de la chaîne WP1.5b (#121–#127) | `cd77ee13f10f8d789d25e4c22fa9ca1f70ba112c` | Diff vide vs `origin/feat/wp1-5b-r5-ring3-file-lifecycle` (`72eb1692`) |
| Correctif défaut bloquant PR #127 | `b3e6a0ff4d5304b865d679eed7acc4a28a97318c` | Déplacement du buffer `SYS_READ` hors des slots de résultats Ring 3 + tests de layout |
| Correctif extents (troncature à zéro) | `f689cd0267db5f3117a98f95cb35b13cd5d0b555` | Tête finale de la PR #128 : libération de l'extent + effacement des champs d'inode lors d'une troncature à 0, avec test hôte dédié |
| SHA de code validé par la CI complète (pré-fusion) | `f689cd0267db5f3117a98f95cb35b13cd5d0b555` | **32/32 checks verts** : runs `51917469170` (push) + `51917472824` (`pull_request` de la PR #128), 16 jobs chacun |
| `main` après fusion (PR #128, merge commit) | `cf89c624ea3db898fba6cc4d0110db27ce7e9ce7` | Fusion manuelle « Create a merge commit » (sans squash ni rebase, sans auto-merge) ; `git diff cf89c624 f689cd02` **vide** (arbres identiques, aucun contenu perdu) ; CI post-fusion run `51927101059` (#808) |

> Note : la PR #128 est la **seule** voie de modification de `main` utilisée (aucun push direct). Grâce au déclencheur `integration/**` ajouté dans `.github/workflows/kernel.yml`, la CI s'exécute automatiquement sur le SHA final exact de la branche d'intégration, et sur le merge commit après fusion.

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

1. **Système de fichiers SYSFS2** (`kernel/src/simple_fs2.rs`) : format on-disk, validation complète du graphe d'inodes/bitmaps/extents, création, écriture, troncature (réduction et extension remplies de zéros, libération de l'extent et des bits de bitmap à la troncature à zéro), suppression de fichiers et répertoires vides.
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
6. **Preuve :** `cargo test --all-features` passe (204/204 sur la tête finale `f689cd02`, dont les deux tests de layout et le test de séquence lifecycle VFS) et le job CI `SYSFS2 QEMU two-boot persistence and redo recovery` passe sur `f689cd02` dans les deux runs (push `51917469170` et `pull_request` `51917472824`). Contrôle négatif exécuté sur un worktree jetable au commit pré-correctif `72eb1692` : le test de layout échoue comme attendu avec `syscall result store [-128, -120) overlaps read buffer [-128, -120)` — la régression détecte bien la cause racine documentée ci-dessus.

## 5. Modifications exclues et raisons

| Catégorie | Branches représentatives | Classe | Raison |
|---|---|---|---|
| Ancienne application Windows / web | `AttaqueComplet`, `Phase2-Parametres-Natifs`, `Phase3-Services-Windows`, `feat/obsidian-*`, `feat/windows-real-desktop`, `feat/native-task-manager*`, `phase3-native-windows-settings`, `master` | F | Hors périmètre du noyau OS autonome ; conservées sans fusion. |
| Prototypes K2 remplacés | `feat/k2-7-preemptive-kernel-scheduler`, `feat/k2-8-fpu-simd-context`, `feat/k2-9-apic-calibrated-clock`, `feat/k2-10-dynamic-kernel-heap`, `feat/k2-11-smp-foundation` | D | Supplantées par la lignée fusionnée `k2-4`, `k2-5`, `k2-6`, `k2-7`, `k2-7b`, `k2-8`, `k2-9-task-sleep-wakeup-on-tss`, `k2-11-smp-ap-startup`. |
| Doublons / obsolètes P0, P1, t8b | `p0-b-ring3-owner`, `p0-b-ring3-task-reservation` (#93), `chore/remove-uncompiled-sources` (#94), `p1-6d-per-cpu-syscall-entry` (#78), `p1-7a-syscall-entry-contracts` (#84), `test/process-context-contracts` (#82), `audit/announced-process-keyboard-state` (#80), `docs/master-prompt-v2-1-reconcile-pr103` (#108), `p1-shell-launch-syscall-fix`, `t8b-smep-smap-uaccess` (#62) | D | Alias, sous-ensemble ou API remplacée dans `main`. #94 supprimerait `process.rs` actif. |
| Deltas réels hors périmètre WP1.5b | `test/ps2-scancode-decoder` (#81), `k2-ps2-*` / `k2-apic-ioapic-irq-routing` (#26/#28/#30/#33), `t8b-smep-smap-validation` (`terminal.rs`), `feature/p2-writable-vfs-storage` (#83 : `tmpfs.rs`, `devfs.rs`, `block.rs`), `p1-6-user-fault-recovery` (extras #DE/#UD, relance shell) | E | Fonctionnalités distinctes absentes de `main` ; conservées intactes pour des PR dédiées ultérieures. |

## 6. Conflits résolus

La chaîne WP1.5b (`#121–#127`) a été fusionnée dans l'ordre exact de ses dépendances. La vérification `git diff origin/feat/wp1-5b-r5-ring3-file-lifecycle..cd77ee13` est **vide** : aucune divergence ni perte de code n'a été introduite par les fusions.

## 7. Commits de la branche d'intégration (`f8e895de..f689cd02`, first-parent)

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
- `0fb27c5b` — `docs(consolidation): add verified final consolidation report`
- `f689cd02` — `fix(sysfs2): reclaim data extent when truncating a file to zero`

La fusion sur `main` a produit le merge commit `cf89c624` (« Merge pull request #128 »), sans squash ni rebase : les 141 commits de la branche d'intégration sont préservés dans l'historique de `main`.

## 8. Validations locales exécutées

| Commande | Résultat |
|---|---|
| `cargo test --all-features --manifest-path kernel/Cargo.toml` | **PASS** — `204 passed; 0 failed; 0 ignored` (inclut `sysfs2_ring3_test::layout_tests::*`, `vfs::tests::persistent_file_lifecycle_*`, `simple_fs2::tests::truncate_to_zero_reclaims_extent_and_handles_repeated_and_empty_files`, matrice crash `sysfs2_journal::tests::*`) |
| `cargo check --all-features --manifest-path kernel/Cargo.toml --target x86_64-unknown-none` | **PASS** (warnings préexistants uniquement) |
| `cargo rustc --manifest-path kernel/Cargo.toml --release --target x86_64-unknown-none --bin systemes-kernel -- -C relocation-model=static -C link-arg=-Tlinker.ld` | **PASS** |
| Même commande avec `--features qemu-sysfs2-ring3-lifecycle-write-test` | **PASS** |
| Même commande avec `--features qemu-sysfs2-ring3-lifecycle-verify-test` | **PASS** |
| `scripts/make-sysfs2.py` + vérification superbloc/CRC-32 | **PASS** — `33 sectors, 17408 bytes, generation=0, crc=0x3ece32f9` |
| Vérification statique `scripts/qemu-sysfs2-persist.sh` et `scripts/qemu-sysfs2-ring3-persist.sh` | **PASS** — les deux scripts réutilisent un unique fichier disque (`sysfs2-persistent.img` et `sysfs2-ring3.img`) avec `sha256sum` après chaque boot |

### Exécution QEMU/OVMF locale (conteneur Docker) reproduisant les jobs CI

L'hôte Windows ne dispose pas de `gnu-efi`/`ovmf`/`xorriso`/`mtools` : les scénarios QEMU de la CI ont été **exécutés localement** dans un conteneur Ubuntu 24.04 (image `sysfs2-ci`, mêmes paquets que le runner `ubuntu-latest`) montant le dépôt, sur l'arbre exact de la branche d'intégration :

| Commande (dans le conteneur) | Résultat |
|---|---|
| `bash scripts/qemu-sysfs2-persist.sh` | **PASS** (`PERSIST_EXIT=0`) — les deux assertions de marqueurs (`SYSTEMES_TEST: SYSFS2 reboot verification passed: persist.txt content and generation=1` après écriture **et** après reprise) sont satisfaites, message final `SYSFS2 two-boot persistent-disk recovery test passed` ; empreintes relevées après chaque boot : `02888238…` (write) puis `63714aee…` (verify) — **différentes**, ce que le script n'asserte pas (il ne compare que les marqueurs ; la reprise modifie légitimement l'état on-disk, journal et compteurs) |
| `bash scripts/qemu-sysfs2-ring3-persist.sh` | **PASS**, `RING3_EXIT=0` — 4 boots (write, verify, lifecycle-write, lifecycle-verify), marqueurs `SYSTEMES_TEST:` des 4 phases présents, aucun `SYSTEMES_KERNEL_FAIL:`, message final `SYSFS2 Ring 3 two-boot persistence and file lifecycle test passed` ; empreintes relevées dans `disk-after-*.sha256` **identiques par paire** (`bb04a80a…` write==verify ; `044c1f36…` lifecycle-write==lifecycle-verify) — fait constaté sur les fichiers produits, le script n'assertant que les marqueurs |
| `bash build/repro-ring3-task.sh 1 2 4 2 2 2` (reproduction du job CI `Ring 3 schedulable task termination`) | **PASS 6/6** — boots 1, 2 et 4 CPUs puis trois boots 2-CPU supplémentaires, tous avec sortie status 33 et marqueurs complets |
| Contrôle négatif : tests de layout sur un worktree jetable au commit pré-correctif `72eb1692` | **ÉCHEC attendu et constaté** — `syscall result store [-128, -120) overlaps read buffer [-128, -120)` : la régression détecte bien la cause racine du défaut #127 |

*Limite restante :* la CI GitHub (runner `ubuntu-latest`) demeure la référence d'autorité pour les 16 jobs ; les exécutions locales ci-dessus en sont la réproduction fidèle, pas un substitut.

## 9. Résultats CI GitHub Actions

### 9.1 Pré-fusion — SHA `f689cd0267db5f3117a98f95cb35b13cd5d0b555` : **32/32 checks verts**

Deux runs complets sur le même SHA (workflow `kernel.yml`, 16 jobs chacun) :

| Run | Événement | URL | Résultat |
|---|---|---|---|
| `51917469170` | `push` (branche d'intégration) | https://github.com/eemntirey/SYSTEMES/actions/runs/51917469170 | **16/16 `success`** (job `Ring 3 schedulable task termination` vert à la 3e tentative — voir section 9.3) |
| `51917472824` | `pull_request` (PR #128) | https://github.com/eemntirey/SYSTEMES/actions/runs/51917472824 | **16/16 `success`** (1re tentative) |

Détail par job (durées UTC, toutes conclusions `success`) :

| Job | run `push` `51917469170` | run `pull_request` `51917472824` |
|---|---|---|
| `SYSFS2 persistent-disk fixture validation` | 07:46:52 → 07:46:59 | 07:46:54 → 07:47:01 |
| `no_std contract tests and x86_64 target check` | 07:46:53 → 07:47:21 | 07:48:04 → 07:48:29 |
| `SYSFS2 QEMU two-boot persistence and redo recovery` | 07:46:52 → 07:48:17 | 07:47:27 → 07:48:46 |
| `Build UEFI loader and boot kernel in QEMU/OVMF` | 07:46:51 → 07:48:11 | 07:46:55 → 07:48:37 |
| `Production boot — userland shell with SYSFS disk` | 07:46:52 → 07:48:10 | 07:47:04 → 07:48:16 |
| `Production boot — userland shell without disk` | 07:46:53 → 07:48:24 | 07:48:06 → 07:49:26 |
| `SMP application processor bring-up` | 07:46:51 → 07:50:36 | 07:46:55 → 07:50:41 |
| `SMP bring-up + BSP scheduler regression` | 07:46:52 → 07:47:44 | 07:48:06 → 07:49:17 |
| `Ring 3 schedulable task termination` | 08:20:01 → 08:21:53 (3e tentative) | 07:47:50 → 07:48:51 |
| `QEMU SMP concurrency matrix (1, 2 and 4 CPUs)` | 07:46:57 → 07:57:42 | 07:46:53 → 07:55:49 |
| `QEMU hardware fault — NX execution must fault` | 07:46:53 → 07:48:00 | 07:48:05 → 07:49:09 |
| `QEMU hardware fault — RX write must fault` | 07:47:03 → 07:48:33 | 07:48:16 → 07:49:25 |
| `QEMU hardware fault — NMI IST2 stack switch` | 07:46:52 → 07:47:59 | 07:48:19 → 07:49:44 |
| `QEMU hardware fault — Machine Check IST3 stack switch` | 07:46:52 → 07:47:59 | 07:47:07 → 07:48:16 |
| `QEMU hardware fault — SMAP must block supervisor read of a user page` | 07:46:51 → 07:48:02 | 07:48:29 → 07:50:01 |
| `QEMU hardware fault — SMEP must block supervisor execution of a user page` | 07:46:53 → 07:48:01 | 07:48:15 → 07:49:11 |

### 9.2 Post-fusion — SHA `cf89c624ea3db898fba6cc4d0110db27ce7e9ce7` (`main`)

Run : https://github.com/eemntirey/SYSTEMES/actions/runs/51927101059 (#808, événement `push` sur `main`)  
Statut : **`completed` / `success` — 16/16 jobs, 0 échec** (jobs SMP : `SMP application processor bring-up` et `QEMU SMP concurrency matrix (1, 2 and 4 CPUs)` — matrice terminée 09:17:45 → 09:27:10 UTC).  
L'arbre de `cf89c624` étant identique à `f689cd02` (`git diff` vide), cette validation post-fusion confirme l'intégralité du contenu de la consolidation sur `main`.

### 9.3 Incident CI : intermittence du job `Ring 3 schedulable task termination` (analysé — sans lien avec cette consolidation)

**Symptôme :** sur le run `push` du SHA `f689cd02`, ce job a échoué deux fois (tentative initiale et première relance) avec `QEMU 2-CPU exited unexpectedly with status 124` — le `timeout 360s` a tué la passe 2-CPU. Aucun `SYSTEMES_KERNEL_FAIL:`, aucune assertion en échec : les deux logs `debug-2.log` sont identiques (6 648 octets) et s'arrêtent après `SYSTEMES_TEST: process reaped only after its final thread exited`, à l'intérieur du test de préemption par timer (`run_qemu_same_process_threads_preemption_test`, `kernel/src/address_space.rs`) qui n'imprime rien tant qu'il n'est pas terminé.

**Pourquoi ce n'est pas une régression de `f689cd02` :**
1. le test concerné et tout son code d'appui (préemption WP1.3f, scheduler, process) sont **antérieurs et inchangés** par la consolidation (`address_space.rs` ne figure pas dans le diff de la PR #128) ;
2. `f689cd02` ne touche que `simple_fs2.rs` (libération d'extent à la troncature à zéro) — chemin **jamais appelé** dans ce scénario (aucun disque, aucune troncature) ;
3. **même arbre, même binaire** : le run `pull_request` du même SHA a passé le même job en **61 s** pendant que le run `push` restait bloqué 360 s ;
4. historique : **12/12 runs verts** de ce job avant cet incident ;
5. reproduction locale (conteneur, même scénario que le job CI) : **6/6 passes**, dont **4 boots 2-CPU** consécutifs.

**Résolution :** 3e tentative du job → `success` (08:20:01 → 08:21:53 UTC) ; le SHA `f689cd02` est donc **32/32 verts**. Précision sur les versions : le runner `ubuntu-latest` installe QEMU **10.2.1** (`1:10.2.1+ds-1ubuntu3.4`, vérifié dans les logs des jobs) alors que le conteneur local exécute QEMU **8.2.2** (Ubuntu 24.04) — les versions **diffèrent**, mais la même 10.2.1 du runner a passé ce job sur le code identique (runs 806 et 808) et la 8.2.2 locale passe également : la version d'émulation n'est donc pas le discriminant. La cause la plus probable est un hang ou un ralentissement lié aux conditions de l'hôte runner (charge / temps de vol) dans du code non modifié — les deux logs `debug-2.log` étant octet-à-octet identiques, un hang déterministe dans le test de préemption reste également possible mais n'a pu être reproduit localement (6/6). Suivi recommandé : si l'échec se reproduit, ouvrir une PR dédiée sur le test de préemption WP1.3f (hors périmètre de cette consolidation, voir section 10.6).

### 9.4 Incident CI : hang `status 124` du job `SYSFS2 QEMU two-boot persistence and redo recovery` sur la PR #129 (analysé — PR de documentation seule)

**Contexte :** la PR #129 (mise à jour de ce rapport) ne modifie qu'un fichier Markdown : `git diff cf89c624 5f7c5e6b` = **1 fichier, `docs/CONSOLIDATION_FINAL_REPORT.md`**. L'arbre kernel/scripts/CI est donc **identique** à celui des runs 803→808 verts (6 succès consécutifs, dont #808 sur `cf89c624`).

**Symptôme :** sur le run #809 (`pull_request`, head `5f7c5e6b`), le job a échoué aux tentatives 1 et 2 (09:34:46→09:39:35 et 09:45:04→09:50:29 UTC), à chaque fois avec exactement : `QEMU Ring 3 lifecycle-write boot exited with status 124 (expected 33)` — le `timeout 240s` du script a tué le 3e boot (`lifecycle-write`). Les boots `write` (~4 s) et `verify` (~2,5 s) du **même run** ont passé, y compris dans les tentatives échouées.

**Point d'arrêt identique (2/2) :** le `debug.log` du boot `lifecycle-write` s'arrête après la dernière ligne `SYSTEMES_TEST: Ring 3 SYSFS2 persistence phase write started`, c'est-à-dire **entre** `kernel/src/sysfs2_ring3_test.rs:301` et `:351` : allocation des frames code/pile, `AddressSpace::create`, `map_user_page`, `create_process_with_task`, `prepare_process_thread`, `publish_process_task`. Provenance du code de cette fenêtre, vérifiée par `git log f8e895de..5f7c5e6b` : le harnais `sysfs2_ring3_test.rs` a été **créé par la chaîne WP1.5b** (8 commits), mais les fonctions appelées (`address_space.rs`, `process.rs`, `scheduler.rs`) sont **totalement inchangées** par la chaîne (historique vide sur ces fichiers) ; et l'ensemble est **identique à celui des 6 runs verts 803→808**. Le boot n'atteint jamais `entering SYSFS2 Ring 3 syscall process`. Les boots `write`/`verify` traversent la **même fenêtre** du même harnais et la franchissent (en ~4 s et ~2,5 s, dans les mêmes tentatives échouées) : le blocage n'est donc **pas déterministe**.

**Ce que le log QEMU exclut :** le stderr de QEMU ne contient que `qemu-system-x86_64: terminating on signal 15 from pid … (timeout)` — **aucun triple fault, aucun reset, aucune erreur KVM/QEMU** : le guest s'est silencieusement arrêté (spin ou `hlt`) alors que QEMU restait sain. Même signature que l'incident 9.3 (hang guest, tué par timeout, aucune assertion, aucun `SYSTEMES_KERNEL_FAIL:`).

**Pourquoi ce n'est pas la PR :** diff limité à un fichier `docs/` (aucun binaire, aucun script impacté) ; le même arbre de code a passé ce job 6 fois aujourd'hui (runs 803→808) ; reproduction locale verte (ci-dessous).

**Résolution :** relance du seul job échoué → 3e tentative **`success`** (10:00:40 → 10:02:21 UTC) ; run #809 `completed/success`, **16/16 checks verts** sur `5f7c5e6b`. Reproduction locale : **5/5 exécutions consécutives** de `scripts/qemu-sysfs2-ring3-persist.sh` complet sur l'arbre exact (20 boots au total, dont 5 boots `lifecycle-write`) — aucun hang.

**Historique du job — distinction des deux modes d'échec :**

| Runs | Conclusions du job | Mode |
|---|---|---|
| 795→802 | 8 échecs **déterministes** | `status 35` + `SYSTEMES_KERNEL_FAIL: Ring 3 partial truncate content mismatch` = le défaut #127, corrigé par `b3e6a0ff` (vérifié sur le log du run 802) |
| 803→808 | 6 succès | après correctif, y compris `cf89c624` (#808) |
| 809 (PR #129) | 2 échecs `status 124` puis succès | hang intermittent du présent incident, distinct du défaut #127 |

**Diagnostic :** hang intermittent **non régressif** dans la fenêtre de création du processus/tâche Ring 3 (aucune assertion atteinte, QEMU sain, stderr limité à `terminating on signal 15`), non déterministe (write/verify franchissent la même fenêtre), non reproductible localement (QEMU 8.2.2 : 5/5), apparaissant sous les conditions de l'hôte runner (QEMU 10.2.1 installé par le job, charge/temps de vol). Le harnais concerné étant issu de la chaîne WP1.5b, une cause racine dans son orchestration (ou son interaction avec `process.rs`/`scheduler.rs` inchangés) reste possible sans être démontrée : aucune modification de code, de test ou de timeout n'a été effectuée (voir la section 10.6 pour le suivi).

## 10. Fonctionnalités incomplètes, limites connues et risques résiduels

1. **Clavier PS/2 / saisie interactive :** `kernel/src/keyboard.rs` reste un stub minimal dans `main`. Le décodeur testable (`test/ps2-scancode-decoder`, PR #81) et la lignée historique `k2-ps2-*` n'ont pas été intégrés dans ce lot.
2. **Systèmes de fichiers additionnels :** `tmpfs.rs`, `devfs.rs` et `block.rs` (PR #83) ainsi que `terminal.rs` (`t8b-smep-smap-validation`) ne font pas partie de `main` ni de cette consolidation.
3. **Warnings de compilation préexistants :**
   - nombreux warnings `unused_unsafe` dans `kernel/src/scheduler.rs` et un dans `address_space.rs` ;
   - `unused_mut` dans `simple_fs2.rs:111` et `vfs.rs:540` ;
   - `dead_code` / `unused_assignments` dans `sysfs2_ring3_test.rs` lors de la compilation des tests hôtes (parce que le module y est inclus pour `layout_tests`).
4. **Fins de ligne Windows (`core.autocrlf`) :** la config Git globale Windows (`true`) et locale (`.git/config`: `false`) peuvent faire apparaître des fichiers LF comme modifiés si `git status` est lancé sans `-c core.autocrlf=false`. Ajouter un `.gitattributes` pourra être traité dans une PR d'hygiène séparée.
5. **Revue humaine et fusion :** effectuée — la PR #128 a été revue puis fusionnée **manuellement** sur `main` le 2026-12-26 (merge commit `cf89c624`, méthode « Create a merge commit », aucun auto-merge), après validation de la CI sur la tête exacte `f689cd02` (32/32 checks verts).
6. **Intermittence CI — deux incidents le 2026-12-26, non régressifs :** deux jobs QEMU distincts ont subi des hangs tués par `timeout` (status 124) **sans aucune assertion** (`SYSTEMES_KERNEL_FAIL:` absent), puis sont repassés verts à la 3e tentative :
   - `Ring 3 schedulable task termination` (section 9.3) : hang dans le test de préemption par timer (WP1.3f, code **entièrement antérieur** à la consolidation — `address_space.rs` inchangé), SHA `f689cd02` — 2 échecs puis vert ;
   - `SYSFS2 QEMU two-boot persistence and redo recovery` (section 9.4) : hang dans la fenêtre de création du processus Ring 3, sur la PR #129 (`5f7c5e6b`, diff **docs seul**) — harnais issu de la chaîne WP1.5b mais **identique à celui des 6 runs verts 803→808**, appels vers `process.rs`/`scheduler.rs` inchangés — 2 échecs puis vert.
   Repros locales vertes (6/6 et 5/5), boots voisins verts dans les mêmes tentatives échouées, QEMU sain dans les deux cas (stderr limité à `terminating on signal 15`). **Aucun timeout n'a été relevé et aucun test n'a été supprimé ou modifié.** Si les échecs se reproduisent, ouvrir des PR dédiées avec instrumentation ciblée (test de préemption WP1.3f ; orchestration du harnais `sysfs2_ring3_test::run` et son interaction scheduler/process) — hors périmètre de cette consolidation.
