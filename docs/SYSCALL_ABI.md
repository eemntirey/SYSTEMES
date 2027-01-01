# SYSTEMES syscall ABI

The x86_64 `SYSCALL` ABI uses `RAX` for the syscall number and return value.
Arguments are passed in `RDI`, `RSI`, `RDX`, `R10`, `R8`, and `R9`, in that
order. `SYSCALL` clobbers `RCX` and `R11`; user flags are sanitized before
return. Pointer arguments must refer to mapped user memory.

| Number | Name | Arguments | Result |
|---:|---|---|---|
| 0 | `SYS_GET_API_VERSION` | — | API version (`1`) |
| 1 | `SYS_WRITE` | `RDI`: fd (`1` serial), `RSI`: buffer, `RDX`: byte count | Bytes written |
| 2 | `SYS_READ` | `RDI`: fd (`1` serial, `>= 3` file), `RSI`: user buffer, `RDX`: maximum bytes | Bytes read; serial stops at newline, file returns `0` at EOF |
| 3 | `SYS_EXIT` | `RDI`: process status | Does not return to user mode; resumes the kernel continuation |
| 4 | `SYS_YIELD` | — | `0`; yields to the kernel scheduler when it has runnable tasks |
| 5 | `SYS_UPTIME` | — | Unsigned 64-bit APIC timer ticks since boot, returned in `RAX` (100 ticks/second) |
| 6 | `SYS_OPEN` | `RDI`: user pointer to absolute UTF-8 path, `RSI`: path byte length (1–255) | File descriptor `>= 3`, or negative errno |
| 7 | `SYS_CLOSE` | `RDI`: file descriptor `>= 3` (file or directory) | `0`, or negative errno |
| 8 | `SYS_READDIR` | `RDI`: directory fd `>= 3` or user pointer to NUL-terminated path; `RSI`: writable user buffer; `RDX`: capacity | Newline-separated entry names; returns bytes written, `0` at EOF |
| 9 | `SYS_CREATE` | `RDI`: user pointer to absolute UTF-8 path; `RSI`: path byte length (1–255) | `0` on durable file creation, or negative errno |
| 10 | `SYS_MKDIR` | `RDI`: user pointer to absolute UTF-8 path; `RSI`: path byte length (1–255) | `0` on durable empty-directory creation, or negative errno |
| 11 | `SYS_UNLINK` | `RDI`: user pointer to absolute UTF-8 path; `RSI`: path byte length (1–255) | `0` on durable regular-file removal, or negative errno |
| 12 | `SYS_RMDIR` | `RDI`: user pointer to absolute UTF-8 path; `RSI`: path byte length (1–255) | `0` on durable empty-directory removal, or negative errno |
| 13 | `SYS_TRUNCATE` | `RDI`: user pointer to absolute UTF-8 path; `RSI`: path byte length (1–255); `RDX`: new size in bytes (`u32`) | `0` on durable size change, or negative errno |
| 14 | `SYS_EXEC` | `RDI`: user pointer to absolute UTF-8 path; `RSI`: path byte length (1–255) | `0` on success (control does not return to the caller's image); negative errno on failure |
| 15 | `SYS_MMAP` | `RDI`: addr (`0` = kernel chooses), `RSI`: length, `RDX`: prot, `R10`: flags (`MAP_ANONYMOUS`), `R8`: fd (ignored), `R9`: offset (ignored) | Mapped virtual address, or negative errno |
| 16 | `SYS_MUNMAP` | `RDI`: addr, `RSI`: length | `0` on success, or negative errno |
| 17 | `SYS_BRK` | `RDI`: desired program break (`0` queries the current break) | New break, or negative errno |
| 18 | `SYS_FORK` | — | Child's PID to the parent, `0` to the child, or negative errno |
| 19 | `SYS_WAITPID` | `RDI`: pid, `RSI`: user pointer to a writable `u64` status, `RDX`: options | Reaped child's PID; `*status` receives its exit status; or negative errno |
| 20 | `SYS_CLONE` | `RDI`: user_entry, `RSI`: stack_virtual_address | Child's TID to parent, `0` to child, or negative errno |
| 21 | `SYS_JOIN` | `RDI`: target_tid, `RSI`: user pointer to a writable `u32` status (optional, `0` to ignore) | `0` on success with `*status` receiving exit code; or negative errno |

`SYS_UPTIME` reads the same monotonic Local APIC timer counter used by the scheduler; it does not read wall-clock time or dereference user memory. Convert to whole seconds with floor division (`ticks / 100`). The unsigned counter wraps modulo `2^64` after `u64::MAX`; callers comparing samples across wrap-around must use wrapping arithmetic.

`SYS_READ` keeps descriptor `1` as the blocking serial console for compatibility with the shell. Descriptors `>= 3` refer to files opened by `SYS_OPEN`; reads advance the per-open-file offset and return `0` at EOF. `SYS_WRITE` uses descriptor `1` for serial output and descriptors `>= 3` for persistent file writes; each bounded 512-byte chunk is committed before its bytes are counted as written. `SYS_CREATE` creates a new empty file in the mounted writable SYSFS2 volume. `SYS_MKDIR` creates an empty directory; `SYS_UNLINK` removes only regular files; `SYS_RMDIR` removes only empty directories (recursive removal is not supported); `SYS_TRUNCATE` changes a regular file's logical size and zeroes the affected byte range. Namespace/allocation changes are committed through the redo journal. Unlink/rmdir return `EBUSY` when a live VFS handle references the target. These mutations reject `/`, relative paths, traversal components and invalid UTF-8. SYSFS1 remains read-only. Reading a directory descriptor returns `EISDIR`. Descriptors `0` and `2` are currently invalid. `SYS_READDIR` accepts either an open directory descriptor or an absolute, NUL-terminated user path (up to 255 bytes). In fd mode it advances the directory handle's entry offset; in path mode it opens a temporary directory handle and closes it before returning. The output buffer is validated and receives complete UTF-8 names separated by `\n`; if the next complete name cannot fit in an empty buffer, the syscall returns `EOVERFLOW`. `SYS_OPEN` copies the path into a bounded kernel buffer, requires valid UTF-8 and an absolute path, and resolves nested components (for example `/docs/readme.txt`). The root path `/` opens the root directory. Relative paths, empty components, `.` and `..`, and embedded NUL are rejected with `EINVAL`; a path longer than 255 bytes or a component longer than the SYSFS name field returns `ENAMETOOLONG`. Storage decision (five-line rationale):
- At boot, the kernel reads the SYSFS image from virtio-blk once and validates its complete size before allocation.
- The image is copied into a kernel-owned `Vec`, then `Box::leak` gives the mounted `SimpleFs` a `'static` backing slice.
- The 64 KiB image cap bounds the permanent memory cost and prevents a hostile superblock from exhausting the heap.
- File syscalls use the persistent in-memory VFS; they do not depend on the virtio device remaining configured or reread disk sectors.
- Missing, unreadable, oversized, or invalid disks leave the root VFS absent and never make a normal boot fatal. The active descriptor table belongs to the single Ring 3 process and all its handles are closed by `SYS_EXIT`.

Errors are returned in `RAX` as negative errno values:

| Value | Name | Meaning |
|---:|---|---|
| `-5` | `EIO` | Serial input/output failure |
| `-10` | `ECHILD` | `SYS_WAITPID`: no such child of the caller |
| `-9` | `EBADF` | Unsupported file descriptor |
| `-14` | `EFAULT` | Invalid, unmapped, or permission-incompatible user buffer |
| `-19` | `ENODEV` | No mounted root filesystem |
| `-20` | `ENOTDIR` | `SYS_READDIR` target is a file, or a path component is not a directory |
| `-21` | `EISDIR` | `SYS_READ` attempted on a directory handle |
| `-75` | `EOVERFLOW` | `SYS_READDIR` buffer cannot fit the next complete name |
| `-17` | `EEXIST` | A directory entry with that name already exists |
| `-39` | `ENOTEMPTY` | `SYS_RMDIR` target directory is not empty |
| `-16` | `EBUSY` | Target inode is still referenced by an open VFS handle |
| `-22` | `EINVAL` | Invalid path or syscall argument |
| `-24` | `EMFILE` | Process has reached the 16-open-file limit |
| `-11` | `EAGAIN` | `SYS_FORK`: process table or PID space exhausted |
| `-36` | `ENAMETOOLONG` | Path exceeds the supported length |
| `-38` | `ENOSYS` | Unknown syscall number, or `SYS_MMAP` without `MAP_ANONYMOUS` |
| `-35` | `EDEADLK` | `SYS_JOIN`: double join or deadlock detected |

`SYS_EXIT` returns through the saved ring-0 continuation, not `SYSRET`. The
kernel restores its address space and releases the exiting process's user
pages and page-table frames before continuing to idle. `SYS_YIELD` is
cooperative and does not promise a switch when there are no other runnable
kernel tasks. `SYS_UPTIME` is monotonic modulo its unsigned 64-bit wrap-around. `SYS_EXIT` closes all descriptors owned by the exiting process before resuming the kernel continuation.


## Périmètre non implémenté — ABI v1

L'ABI v1 actuellement implémentée couvre les numéros **0 à 21** du tableau ci-dessus. Les appels suivants ne sont pas implémentés et aucun numéro ne leur est attribué par ce document :

- IPC/descripteurs : `pipe`, `dup`, `dup2`, `ioctl`.
- Temps : `clock_gettime`, `nanosleep` en ABI utilisateur.
- Répertoires : `chdir`, `getcwd`.

### `SYS_MMAP` (numéro 15)

`SYS_MMAP` crée un mapping anonyme (`MAP_ANONYMOUS` requis), aligné sur la page, dans l'espace virtuel utilisateur. Le noyau alloue et zéro une page physique par page du intervalle, vérifie que l'intervalle est à l'intérieur de la fenêtre utilisateur `[USER_BASE, USER_LIMIT)`, refuse tout chevauchement avec un mapping existant, détecte les dépassements d'entier et rejette les arguments invalides.

Emplacement : les mappings anonymes sont placés à partir de `USER_HEAP_CEILING` (`USER_BASE + 0x100_0000`, 16 MiB dans la fenêtre utilisateur) et uniquement au-dessus. La région `[USER_HEAP_BASE, USER_HEAP_CEILING)` (`USER_BASE + 0x20_0000` à `+ 0x100_0000`) est réservée au tas `brk` : `mmap` y est refusé (`EINVAL`), ce qui garantit par construction que la croissance du tas ne chevauche jamais un mapping anonyme. Un `addr` explicite (`RDI != 0`) doit être aligné sur la page, `>= USER_HEAP_CEILING`, dans la fenêtre utilisateur et libre ; sinon `EINVAL`.

Permissions (`RDX` prot) :
- `PROT_READ | PROT_EXEC` → lecture seule, exécutable.
- `PROT_READ | PROT_WRITE` → lecture/écriture, non exécutable.
- `PROT_READ` seule → lecture seule, non exécutable.
- `PROT_WRITE | PROT_EXEC` est refusé (W^X). `PROT_READ` est obligatoire.

Échecs : `EINVAL` (longueur nulle, prot invalide/W^X, intervalle hors fenêtre ou chevauchant, hint invalide), `ENOSYS` (mapping non anonyme, `MAP_ANONYMOUS` absent), `ENOMEM` (épuisement des frames physiques).

### `SYS_MUNMAP` (numéro 16)

`SYS_MUNMAP` démonte les pages chevauchant `[addr, addr + length)`, libère les frames possédées, efface les entrées de table de pages et invalide le TLB (`invlpg`). Un intervalle partiel coupe le mapping existant en préservant les fragments de tête et de queue non touchés. La double libération d'un intervalle déjà libre est un succès sans effet (pas de double-libération de frames).

### `SYS_BRK` (numéro 17)

`SYS_BRK` établit ou redimensionne le tas utilisateur. Avec `addr == 0` il retourne la brk courante (sans la modifier) ; la brk initiale d'un processus est `USER_HEAP_BASE` (tas vide). Sinon il positionne la brk à `addr` (alignée sur la page), en croissant (mapping de nouvelles pages lecture/écriture non-exécutables) ou en réduisant (démontage des pages au-dessus de `addr`, libération des frames). Le tas est confiné à la région réservée `[USER_HEAP_BASE, USER_HEAP_CEILING]` : en dessous, `EINVAL` (collision avec les segments ELF et la pile utilisateur) ; au-dessus, `ENOMEM` (la fenêtre `mmap` prend le relais). La croissance ne chevauche jamais un autre mapping. Retourne la nouvelle brk.

### `SYS_FORK` (numéro 18)

`SYS_FORK` crée un processus enfant : PID unique, espace d'adressage privé qui est une **copie profonde initiale** de la mémoire utilisateur du parent (chaque page allouée, zéro puis copiée via la mapping identité — indépendance totale des données, pas de partage de frames), et réservation scheduler propre sur le CPU appelant (les tâches Ring 3 sont CPU-affines).

Sémantique définie pour la Phase F :
- **Table de descripteurs : l'enfant démarre avec une table vide.** Les descripteurs ne sont pas hérités, afin qu'aucun handle VFS ne soit jamais partagé entre deux processus (pas de double-fermeture possible).
- **Reprise de l'enfant :** le noyau mappe une page de trampoline en `USER_BASE + 0x2000` (lecture seule + exécutable, `RAX = 0` puis `jmp` vers l'instruction suivant le `SYS_FORK` du parent). La pile utilisateur de l'enfant est la copie octave par octave de la pile du parent au moment du syscall : la chaîne d'appels et les registres sauvegardés (callee-saved) sont restaurés correctement.
- **Registres volatils non préservés :** `RCX`, `RDX`, `RSI`, `RDI`, `R8`–`R11` ne sont pas conservés à travers le retour de `fork()` dans l'enfant (contrairement à POSIX). Le code utilisateur doit recharger ses valeurs depuis la mémoire après l'appel, comme pour tout syscall.
- Le tas (`brk`) de l'enfant réplique la brk du parent.

Valeur de retour : le PID de l'enfant dans le parent, `0` dans l'enfant. En cas d'échec (table pleine → `EAGAIN`, frames épuisées → `ENOMEM`), aucun enfant n'est laissé derrière (l'espace partiel est détruit, un enfant non publié est discarded avec ses frames) et le parent continue.

### `SYS_WAITPID` (numéro 19)

`SYS_WAITPID` attend la terminaison d'un enfant. `RDI` sélectionne la cible : `pid > 0` attend cet enfant précis (qui doit avoir `ppid == appelant`, sinon `ECHILD`) ; `RDI == -1` (`u64::MAX`) attend **n'importe quel** enfant de l'appelant ; `pid == 0` et `pid < -1` sont `EINVAL`.

Statut : le statut de sortie est écrit dans le `u64` utilisateur pointé par `RSI` (valeur brute : code de sortie passé à `SYS_EXIT`, ou le statut de fault truncate `0x7FA01701` si l'enfant a été terminé par une page fault Ring 3). Retour : le PID de l'enfant collecté, ou un errno négatif.

Sémantique :
- Le statut est enregistré au dernier exit du thread enfant dans une table bornée (`MAX_PROCESSES`), puis **consommé exactement une fois** par `waitpid`. Un enfant terminé avant le premier appel à `waitpid` est donc toujours collectable (le statut survit au réaper qui retire le slot), et un second `waitpid` sur le même enfant retourne `ECHILD`.
- Si l'enfant tourne encore, seule la tâche appelante attend ; le noyau dans son ensemble n'est jamais bloqué (les autres tâches continuent). L'attendant est réveillé par `wake_waiters_for` à la sortie de l'enfant ; s'aucune tâche alternative n'est exécutable, l'attendant sonde en cédant au scheduler (`yield`) au lieu d'échouer.
- `ECHILD` : `pid` n'est pas un enfant de l'appelant, n'existe pas, ou son statut a déjà été consommé.
- Aucun zombie permanent : le réaper différé récupère le slot et libère les frames ; la table de statuts est bornée et FIFO-évictée si un parent ne collecte jamais.
- Pas de `WNOHANG` ni de timeout en Phase F : un enfant qui ne termine jamais garde l'attendant en attente (documenté).

### `SYS_JOIN` (numéro 21)

`SYS_JOIN` attend la terminaison d'un thread dans le même processus. `RDI` contient le TID du thread cible (doit être un thread du processus appelant, non-nul) ; `RSI` est un pointeur utilisateur vers un `u32` pour recevoir le code de sortie (peut être `0` pour ignorer).

Statut : le code de sortie du thread est écrit dans le `u32` utilisateur pointé par `RSI` si non-nul. Retour : `0` sur succès, ou un errno négatif.

Sémantique :
- Le code de sortie est enregistré à la sortie du thread cible dans une table bornée, puis **consommé exactement une fois** par `join`. Un thread terminé avant l'appel à `join` est donc toujours collectable, et un second `join` sur le même thread retourne `EDEADLK`.
- Si le thread cible tourne encore, seule la tâche appelante attend ; le noyau dans son ensemble n'est jamais bloqué. L'attendant est réveillé à la sortie du thread cible ; s'aucune tâche alternative n'est exécutable, l'attendant sonde en cédant au scheduler (`yield`) au lieu d'échouer.
- `EINVAL` : `target_tid` est nul, ou désigne le thread appelant lui-même (auto-join refusé).
- `ECHILD` : `target_tid` n'est pas un thread du processus appelant, ou n'existe pas.
- `EDEADLK` : double join détecté (le statut a déjà été consommé).
- Pas de `WNOHANG` ni de timeout : un thread qui ne termine jamais garde l'attendant en attente (documenté).

Le code de sortie *du processus* (tel que rapporté par le parent via `waitpid` et par le shell `[run] exited with status`) est celui du **thread initial** (TID 1), même si un clone termine plus tard avec un code différent. C'est ce que `sysfs`/shell affichent et `waitpid` retient.

### `SYS_EXEC` (numéro 14)

`SYS_EXEC` remplace l'image du processus courant par un ELF64 chargé depuis le VFS. Le PID, la table de descripteurs, la réservation scheduler et l'adresse-space du noyau sont préservés ; seule l'adresse-space utilisateur, le point d'entrée et la pile utilisateur changent. En cas de succès le contrôle ne revient pas à l'image appelante : le chemin de retour `SYSCALL`/`SYSRET` reprend au point d'entrée de l'ELF sur sa nouvelle pile. En cas d'échec (fichier introuvable, ELF mal formé, manque de mémoire, ...), le processus courant continue et un `errno` négatif est retourné dans `RAX`. L'ELF chargé ne doit jamais combiner les permissions d'écriture et d'exécution sur une même page (W^X).


### Descripteurs et isolation par processus

Le dispatcher actuellement compilé doit être la référence pour l'état des descripteurs. Tant que les chemins `SYS_OPEN`, `SYS_READ`, `SYS_CLOSE` et `SYS_READDIR` n'utilisent pas explicitement la table appartenant au processus courant, ne pas annoncer une isolation complète des descripteurs entre processus sur la seule base du modèle `ProcessFileTable`. La table réellement consultée par chaque syscall doit être vérifiée dans `kernel/src/syscall.rs` et couverte par un test concurrent multi-processus.

## Addendum de cohérence — 1er janvier 2027

Le code de `kernel/src/process.rs` montre qu'un `Process` possède son propre `ProcessFileTable`; le dispatcher `kernel/src/syscall.rs` passe par `with_current_process_file_table` pour les opérations sur les descripteurs. La réserve historique ci-dessus (« tant que ... ») est donc dépassée pour l'architecture du code : la séparation par processus est implémentée. Limite de preuve conservée : le dernier run CI ne démontre pas encore un scénario E2E concurrent multi-processus réutilisant le même numéro de FD. Le contrat ABI comprend `SYS_CLONE` n°20 et `SYS_JOIN` n°21. L'implémentation de ces appels ne vaut pas preuve de concurrence Ring 3 SMP.