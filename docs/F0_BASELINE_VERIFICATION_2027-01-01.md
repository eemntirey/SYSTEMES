# F0 — vérification de la baseline SYSTEMES (2027-01-01)

## Verdict

**Baseline partiellement vérifiée — ne pas démarrer F1/F2 comme si l'audit historique était entièrement confirmé.**

- HEAD contrôlé : `0f8dfc72c9ca7f19f232340c61e157c3ed3cedbf` (main).
- Parent : `f2436a73b028611f3b5b0ed88e00ccddcc205091`.
- Branche d'exécution : `audit/verify-baseline-2027-01`, créée depuis `work/systemes-gap-closure-2027-01-01`.
- Arbre GitHub récursif : 84 entrées, réponse non tronquée.
- Aucun code source n'a été modifié pendant F0. Cette étape est une vérification et une mise à jour de preuve.

## 1. Sources examinées

- `kernel/src/lib.rs`
- `kernel/src/main.rs`
- `kernel/src/keyboard.rs`
- `kernel/src/rtc.rs`
- `kernel/src/syscall.rs`
- `kernel/Cargo.toml`
- `rust-toolchain.toml`
- `.github/workflows/kernel.yml`
- `docs/STATE.md`
- `docs/SYSCALL_ABI.md`
- Arbre Git complet du SHA contrôlé.

## 2. Résultats vérifiés

### 2.1 Sources Rust et modules

L'arbre contient 35 fichiers Rust sous `kernel/src`.

Dans `kernel/src/lib.rs`, les déclarations publiques incluent notamment `syscall`, `process`, `scheduler`, `apic`, `pci`, `virtio_blk`, `vfs`, `simple_fs2` et les autres modules listés. Les sources `keyboard.rs` et `rtc.rs` existent dans l'arbre, mais aucune déclaration `mod keyboard` / `mod rtc` ni inclusion par chemin n'a été trouvée dans les fichiers d'entrée `lib.rs` et `main.rs) examinés.

- **Confirmé :** `keyboard.rs` est un stub : `poll()` renvoie toujours `0`.
- **Confirmé :** le pilote clavier n'est pas relié au graphe de modules compilés observé.
- **Confirmé :** `rtc.rs` contient une implémentation RTC et des fonctions de conversion/calendrier, mais n'est pas relié au graphe de modules compilés observé.
- **Conséquence :** les tests éventuellement présents dans `rtc.rs` ne sont pas exécutés par les tests du crate tant que le module n'est pas inclus. Ne pas créditer ces tests comme couverture CI.

### 2.2 ABI et appels système

Le fichier `docs/SYSCALL_ABI.md` énumère les numéros **0 à 13** :
`GET_API_VERSION`, `WRITE`, `READ`, `EXIT`, `YIELD`, `UPTIME`, `OPEN`, `CLOSE`, `READDIR`, `CREATE`, `MKDIR`, `UNLINK`, `RMDIR`, `TRUNCATE`.

Le même document précise explicitement que `fork`, `exec`, `waitpid`, `mmap`, `munmap`, `brk`, `pipe`, `dup`, `ioctl`, `clock_gettime`, `nanosleep`, `chdir` et `getcwd` ne sont pas implémentés dans l'ABI v1. Les annonces historiques de commit ne doivent donc pas servir de preuve d'implémentation.

### 2.3 Documentation d'état

`docs/STATE.md` indique toujours une actualisation au **25 novembre 2026** et un ancien commit de référence `7ddbe0d2...`. Il est obsolète comme page d'état courant et doit être actualisé dans un lot documentaire dédié, sans écraser son historique utile.

### 2.4 CI GitHub sur le HEAD contrôlé

Workflow : **SYSTEMES autonomous OS CI**, run **#903**, ID `53098632731`, déclenché par push sur le SHA `0f8dfc72c9ca7f19f232340c61e157c3ed3cedbf`.

Au dernier relevé :
- **14 jobs terminés avec succès**.
- **2 jobs encore en cours** : `QEMU SMP concurrency matrix (1, 2 and 4 CPUs)` et `SMP application processor bring-up`.
- Jobs déjà verts : tests de contrat no_std et vérification cible x86_64, boots production avec/sans disque, persistance SYSFS2 sur deux boots, fixture SYSFS2, UEFI/QEMU, tests NX, RX, SMAP, SMEP, NMI/MCE IST, Ring 3 task termination et régression scheduler SMP.

**Verdict CI global : PENDING**, et non PASS, tant que les deux jobs SMP n'ont pas terminé. Le statut combiné GitHub ne renvoyait pas de status contexts distincts au moment du contrôle.

Lien : https://github.com/eemntirey/SYSTEMES/actions/runs/53098632731

## 3. Écarts entre l'audit historique et la baseline actuelle

| Sujet | Audit historique | Résultat F0 |
|---|---|---|
| HEAD audité | `f2436a73` | `main` a avancé à `0f8dfc72` avec ajout documentaire uniquement |
| Clavier | source stub non compilée | Confirmé ; `poll() = 0`, module non déclaré |
| RTC | source non compilée | Confirmé ; module non déclaré |
| Syscalls | 14, numéros 0–13 | Cohérent avec `SYSCALL_ABI.md` |
| fork/exec/waitpid/mmap/brk | absents | ABI documente explicitement leur absence |
| État global | `docs/STATE.md` ancien | Confirmé obsolète (25 novembre) |
| CI | non rejouée dans l'audit source | CI GitHub run #903 observée ; 14 succès, 2 en cours au relevé |

## 4. Décisions de travail

1. Ne pas intégrer directement `keyboard.rs` : le stub n'est pas un pilote et ne doit pas être promu en module fonctionnel.
2. Garder `rtc.rs` hors du chemin de build jusqu'à ce que le contrat d'initialisation CMOS, la sérialisation des accès aux ports et l'API d'horloge soient revus. Son code ne doit pas être activé uniquement pour faire passer ses tests.
3. F1 doit traiter explicitement les deux sources orphelines : intégration réelle, déplacement vers un emplacement de prototype clairement non compilé, ou suppression après vérification de dépendances. Ajouter un garde-fou CI qui distingue les fichiers de modules attendus des sources explicitement exclues.
4. La mise à jour de `docs/STATE.md` doit référencer le SHA actuel et renvoyer vers la matrice complète datée, tout en conservant l'historique.
5. Attendre la fin du run #903 avant de déclarer la baseline CI verte.

## 5. Critères de sortie F0

| Critère | Résultat |
|---|---|
| SHA main et arbre de référence identifiés | PASS |
| Arbre récursif complet non tronqué | PASS |
| Modules clavier/RTC examinés | PASS — sources non déclarées |
| ABI documentée comparée | PASS — 0 à 13 confirmés par le document |
| État documentaire examiné | PASS — STATE obsolète |
| CI actuelle observée | PARTIAL — 14/16 jobs verts au dernier relevé |
| Tous les jobs CI terminés verts | PENDING |
| Compilation/tests rejoués indépendamment hors GitHub Actions | NON EFFECTUÉ |

**F0 n'est pas totalement clos tant que le run #903 n'a pas terminé.** Les vérifications de code et de documentation ci-dessus sont établies sur le SHA indiqué ; les résultats de CI sont ceux de GitHub Actions, pas une exécution locale indépendante.
