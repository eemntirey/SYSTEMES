# WP1.3b-FIX — Correction de la validation SYS_JOIN

**Branche :** `fix/wp1-3b-join-validation`
**Base conservée :** `bb8df07a` (WP1.3b: Thread Join & Lifecycle, SYS_JOIN 21)
**Décision :** `PARTIAL` — implémentation conservée, défauts de validation et de cycle de vie corrigés ; fusion non autorisée tant que la concurrence SMP réelle des threads Ring 3 n'est pas prouvée.

---

## 1. Défaut de validation (constat initial)

Le contre-audit a montré que le harnais QEMU déclarait `PASS` alors que
`thread_join_test.elf` terminait avec le statut **43** :

- `qemu_test_harness.py` ne vérifiait pas la ligne `[run] exited with status N`.
- `run_join_test.py` retombait sur le marqueur texte `thread_join_test: PASS`
  en l'absence de statut, ce qui masquait un échec.

Correction :

- `scripts/qemu_test_harness.py` : `command_exit_statuses()` +
  `verify_command_exit_status()`. Pour `run`/`exec`, une ligne de statut
  absente est un échec ; tout statut non nul est un échec ; les commandes shell
  ordinaires (sans statut programme) ne sont pas jugées. `check_command_exit_status()`
  est utilisé par `run_qemu_test`, la CLI `--cmd`, `regression_test.py` et
  `test-e2e.py`.
- `scripts/test-e2e.py` : les cinq ELF doivent tous rapporter un statut et
  tous être à 0 (`statuses == [0,0,0,0,0]`) ; idem après reboot et en boot ISO.
- `scripts/test_harness_status.py` (nouveau) : test hôte verrouillant le cas
  historique — sortie contenant `thread_join_test: PASS` mais
  `[run] exited with status 43` => **rejet**.
- `run_join_test.py` : validation stricte via `verify_command_exit_status()`.

## 2. Défauts noyau découverts en exécutant réellement les tests

### 2.1 Code de sortie du processus pris sur le dernier thread sortant

`mark_thread_exited()` affectait le code du thread sortant en dernier au
processus et au statut `waitpid`. Un clone sortant avec 43 faisait donc
terminer le processus avec 43 même si le thread principal sortait avec 0.

Correction (`kernel/src/process.rs`) : quand tous les threads sont terminés,
le code de sortie du processus et le statut `waitpid` retenu sont ceux du
**thread initial (TID 1)**.

### 2.2 `CURRENT_PID` effacé dès la sortie d'un thread non final

`CURRENT_PID[cpu]` était remis à 0 à chaque `mark_thread_exited`, alors que des
threads frères tournaient encore. Correction : l'effacement n'a lieu que lorsque
le processus entre réellement en `Exited` (dernier thread sorti).

### 2.3 Pile utilisateur (`user_rsp`) non sauvegardée au changement de tâche

`Ring3CpuState` ne contenait pas `SyscallCpuLocal.user_rsp`, écrite à l'entrée
`SYSCALL` et relue par `SYSRET`. Un thread bloqué dans `join` puis préempté
reprenait donc avec la pile utilisateur d'un autre thread : le thread principal
ré-exécutait `thread2_entry` et sortait avec 43. C'était la cause racine du
symptôme observé en QEMU.

Correction (`kernel/src/interrupts.rs`) : `user_rsp` ajouté à `Ring3CpuState`,
sauvegardé par `snapshot_ring3_cpu_state()` et restauré par
`write_ring3_cpu_state()` ; le test hôte de round-trip couvre ce champ.

### 2.4 Course à la publication d'une tâche Ring 3

Entre `scheduler::publish_ring3_task()` (tâche `Runnable` dans le scheduler) et
la mise à jour `Runnable` du thread/processus, une interruption timer pouvait
exécuter la nouvelle tâche alors que son enregistrement processus était encore
`Publishing`/`Prepared` => `halt_invalid_process_thread()` (gel aléatoire au
premier `run`). Correction (`kernel/src/process.rs`) : section de publication
protégée par masquage des interruptions sur le CPU courant (tâche CPU-affine),
avec rollback en cas d'échec.

### 2.5 Pile fournie par `SYS_CLONE` remappée en double

`reserve_process_thread()` appelait toujours `allocate_user_stack_page()`, qui
échouait en `AlreadyMapped` pour une pile déjà `mmap`ée (cas `thread_test.elf`
avec pile explicite). Correction : si la page est déjà mappée, sa borne haute
est calculée sans la remapper ; sinon la page est allouée comme avant.

### 2.6 Fuite des slots de tâches scheduler et des états de join

- `scheduler::release_ring3_task(handle)` (nouveau) libère un slot terminal au
  reap ; refuse les réservations/tâches vivantes. Après 7 processus/threads
  sortis, `MAX_TASKS = 8` était épuisé et `SYS_CLONE` échouait.
- `reap_process()` et `destroy_reaped_process()` libèrent les slots des threads
  du processus.
- `purge_thread_join_state(pid)` (nouveau) supprime les entrées de file
  d'attente et de statut de join d'un processus reaped.
- `ThreadJoinEntry` porte désormais `pid` : un TID identique dans un autre
  processus ne peut plus voler un réveil de join.

### 2.7 Bring-up SMP impossible sur le build de production

`boot.rs` ne réservait la page de trampoline sous 1 MiB que sous features de
test ; en production `bring_up_application_processors()` échouait avec
`no-low-memory-page`. La réservation est désormais faite sur tout build.

## 3. Tests de nettoyage ajoutés (hôte, exécutables)

`kernel/src/process.rs`, `cargo test --lib` :

- `join_waiter_is_released_and_status_retained_when_target_exits` — l'entrée
  d'attente est retirée à la sortie de la cible, le statut est consommé une
  seule fois.
- `join_waiter_for_another_process_is_preserved` — même TID numérique dans deux
  processus : le réveil de A ne consomme pas l'attente de B.
- `reap_purges_thread_join_state_for_the_process` — `reap_process()` ne laisse
  aucune entrée de join ni slot de tâche derrière lui.
- `reap_releases_ring3_task_slots_for_reuse` — le slot terminal est réutilisable
  immédiatement par la tâche suivante.
- `final_sibling_exit_does_not_mask_initial_threads_exit_code`,
  `initial_thread_exits_last_keeps_its_own_exit_code` — sémantique du code de
  sortie de processus.

Les fixtures hôte ne touchent plus aux tables de pages : `add_test_thread()`
construit directement le thread + la réservation scheduler ; `read_cr3()` est
ignoré sous `cfg(test)` dans `reap_process()`/`AddressSpace::destroy()` ;
`allocate_user_stack_page()` échoue proprement sous `cfg(test)`.

## 4. Preuves exécutées (1er janvier 2027)

| Vérification | Commande | Résultat |
|---|---|---|
| Tests hôte (défaut) | `cargo test --lib -- --test-threads=1` (kernel/) | **256 passed, 0 failed** |
| Tests hôte (+fat32) | `cargo test --lib --features fat32 -- --test-threads=1` | **296 passed, 0 failed** |
| Tests hôte (toutes features, CI) | `cargo test --lib --all-features -- --test-threads=1` | **296 passed, 0 failed** |
| Compilation bare-metal (CI) | `cargo check --all-features --target x86_64-unknown-none` | PASS (warnings seulement) |
| Unité harnais | `python scripts/test_harness_status.py` | **7/7 PASS** (statut 43 rejeté) |
| E2E QEMU 1 CPU | `python scripts/test-e2e.py --skip-build` | **PASS** (3 runs consécutifs) ; statuts ELF `[0, 0, 0, 0, 0]` |
| QEMU isolé | `thread_join_test.elf` seul | `failures=0`, `[run] exited with status 0` |
| Répétition / cleanup | 3×`thread_test` + 3×`thread_join_test` + `hello` | **7/7 statuts 0** (aucune fuite de slot) |
| SMP 2 CPU | `python scripts/test_smp2_join.py` (`-smp 2`) | **PASS partiel** — `AP 1 started in kernel long mode`, statuts `[0, 0, 0]` |

### Portée SMP — limite explicite

Avec `-smp 2`, QEMU expose 2 processeurs et l'AP 1 démarre bien en mode long
noyau (`SYSTEMES_TEST: AP 1 started in kernel long mode`). Cependant le chemin
de boot de production **parke les AP après validation** et les threads Ring 3
restent CPU-affines au BSP. `SYS_JOIN` concurrent sur deux CPU n'est donc
**pas** prouvé par ce test. La validation SMP complète reste **en attente**.

## 5. Fichiers modifiés (périmètre WP1.3b-FIX)

| Fichier | Changement |
|---|---|
| `kernel/src/process.rs` | code de sortie TID 1, `CURRENT_PID`, join par `(pid, tid)`, purge join, libération slots, pile explicite, fenêtre de publication, fixtures/tests hôte |
| `kernel/src/interrupts.rs` | `user_rsp` dans `Ring3CpuState` (snapshot/restore) + test round-trip |
| `kernel/src/scheduler.rs` | `release_ring3_task()` |
| `kernel/src/address_space.rs` | garde `read_cr3` sous `cfg(test)` pour `destroy()` ; `allocate_user_stack_page` cfg(test) |
| `kernel/src/boot.rs` | réservation inconditionnelle du trampoline SMP |
| `kernel/src/smp.rs`, `kernel/Cargo.toml` | retrait du câblage incomplet `qemu-ring3-tlb-shootdown-test` (fonction inexistante) qui cassait `--all-features` |
| `userland/src/bin/thread_join_test.rs` | 4 threads créés avant join, join null-status, double join sur 3 threads |
| `scripts/qemu_test_harness.py` | validation stricte du statut de sortie |
| `scripts/test_harness_status.py`, `scripts/test_smp2_join.py` | nouveaux tests hôte / SMP2 |
| `scripts/test-e2e.py`, `scripts/regression_test.py` | statuts stricts, `thread_join_test` dans le parcours, teardown vérifié |
| `docs/WP1_3B_THREAD_JOIN_REPORT.md`, `docs/PLAN_PROCHAINE_ETAPE.md` | addendum et priorité WP1.3b-FIX |

## 6. Règles de qualité appliquées

- Un test compilé n'est pas un test exécuté : `cargo test --lib` et
  `--all-features` sont exécutés et passent sur l'hôte.
- Un test exécuté n'est pas un test réussi : le harnais exige un statut 0
  explicite et `test-e2e.py` vérifie tous les statuts.
- Un démarrage QEMU ne prouve pas tout : chaque programme est vérifié
  individuellement (sortie + statut).
- Un test mono-CPU ne certifie pas SMP : la portée du test `-smp 2` est
  explicitement limitée (AP en ligne, threads BSP-affines).
- Un commit ne signifie pas prêt à fusionner : verdict **PARTIAL**, WP1.4 reste
  bloqué.


## Addendum CI — 1er janvier 2027

Le SHA `83aeef2ba94636191736767b1b1cb4995b6a600b` a un run CI ultérieur [53127309901](https://github.com/eemntirey/SYSTEMES/actions/runs/53127309901) avec **15 jobs success et 1 failure**. L'échec est le job SYSFS2 QEMU two-boot persistence : le test Ring 3 CREATE/WRITE expire après 240 s, avec code QEMU 124 au lieu du code attendu 33. La trace atteint `SYSTEMES_TEST: entering SYSFS2 Ring 3 syscall process`, sans marqueur de progression ultérieur.

Les résultats locaux et mono-CPU indiqués dans la section 4 restent des résultats historiques de leur exécution ; ils ne remplacent pas cette preuve CI plus récente. Le statut reste **PARTIAL / NOT READY TO MERGE**. La concurrence des threads Ring 3 SMP n'est pas prouvée. La cause racine du timeout SYSFS2 n'est pas encore établie ; PR #133 est une instrumentation diagnostique, pas un correctif.
