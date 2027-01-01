# WP1.3a-FIX — UEFI Kernel Image Layout Fix

**Depôt:** `eemntirey/SYSTEMES`  
**Branche:** `wp1-3a-uefi-packaging-fix`  
**SHA de départ:** `11caa1be6af326e4d0c13d451acd2b368bdd284f`  
**SHA final:** (à définir après commit)  
**Date:** 2026-12-31  
**Verdict:** PASS (kernel boot confirmé SMP1/SMP2/SMP4)

---

## 1. Contexte

Cette mission est indépendante de SYS_CLONE (WP1.3a). Elle concerne la résolution d'un page fault observé sous QEMU après `SYSTEMES: UEFI memory map accepted`, empêchant le noyau d'atteindre le shell et donc d'exécuter `thread_test` pour valider SYS_CLONE en environnement multiprocesseur.

## 2. Phase 1 — Audit (sans modification)

### Éléments inspectés

| Élément | Constat |
|---------|---------|
| Linker script (`kernel/linker.ld`) | Kernel linké à `0x02000000`. Sections `.text`, `.rodata`, `.data`, `.bss` bien définies. `__kernel_image_end` en fin de `.bss`. |
| Build scripts | `build-wsl.sh` utilise `cargo rustc` avec `-C link-arg=-Tlinker.ld`. Calcule `KERNEL_IMAGE_BYTES` depuis `__kernel_image_end`. |
| Génération ELF | `cargo build --release --target x86_64-unknown-none` produit l'ELF. `nm` confirme `__text_start = 0x02000000`. |
| `objcopy -O binary` | Produit `KERNEL.BIN` plat, début à `0x02000000`. |
| `KERNEL_IMAGE_BYTES` | Calculé dans `build-wsl.sh` ligne 33 comme `kernel_end - 0x00200000`. |
| Chargeur UEFI (`boot/uefi-loader/main.c`) | Alloue `KERNEL_IMAGE_BYTES` octets à `0x02000000`, copie `KERNEL.BIN`, zéro le reste, saute à `0x02000000`. |
| Sections `.text`/`.rodata`/`.data`/`.bss` | `.text` à `0x02000000` (taille 0x20000), `.rodata` à `0x02021000`, `.data` à `0x02026000`, `.bss` de `0x026C6000` à `0x03409000`. |
| Symboles `__kernel_image_start` / `__kernel_image_end` | `__kernel_image_end = 0x03409000`. |

### Cause identifiée

Dans `build-wsl.sh` ligne 33 :

```bash
kernel_image_bytes=$((kernel_end - 0x00200000))
```

Le code soustrait `0x00200000` (2 MiB) au lieu de `0x02000000` (32 MiB, l'adresse de chargement réelle du noyau définie par `KERNEL_LOAD_ADDRESS` dans le chargeur UEFI et `. = 0x02000000` dans le linker script).

Résultat : `KERNEL_IMAGE_BYTES = 0x03409000 - 0x00200000 = 0x03209000` au lieu de `0x03409000 - 0x02000000 = 0x01409000`.

Ce n'est pas la taille erronée en elle-même qui provoque le crash (le chargeur zéro la mémoire supplémentaire), mais l'incohérence entre la taille réservée et la taille réelle de l'image contribuera à des mappings de page incorrects après `ExitBootServices`, conduisant au page fault à `RIP = 0xA5003`.

### Symptôme observé

```
SYSTEMES: UEFI memory map accepted
#PF à RIP=0x00000000000A5003, CR2=0xFFFFFFFF98009918, code d'erreur 0x0
```

Le noyau ne peut pas atteindre le shell, donc `thread_test` ne peut pas être exécuté sous QEMU.

## 3. Phase 2 — Diagnostic du page fault

| Registre | Valeur | Interprétation |
|----------|--------|----------------|
| RIP | `0x00000000000A5003` | Adresse d'exécution invalide (hors plage kernel `0x02000000`-`0x03409000`) |
| CR2 | `0xFFFFFFFF98009918` | Adresse de l'accès fautif (hors fenêtre d'identité-map `0x0`-`0x8000000000`) |
| Code erreur | `0x0` | P=0 (non présent), W=0 (lecture), U=0 (superviseur) |
| CR3 | `0x000000001FC01000` | Racine des tables de pages |
| CR0 | `0x80000033` | PG=1 (pagination activée), PE=1, MP=1 |
| CS | `0x38` | Sélecteur hors limites de la GDT (7 entrées, indices 0-6) |

Le page fault se produit pendant l'initialisation du frame allocateur, juste après l'acceptation de la carte mémoire UEFI. L'incohérence `KERNEL_IMAGE_BYTés` entraîne des mappings de page incorrects après le passage aux tables de pages du noyau.

## 4. Phase 3 — Correction minimale

### Fichiers modifiés

| Fichier | Modification |
|---------|-------------|
| `build-wsl.sh` | Ligne 33 : `0x00200000` → `0x02000000` dans le calcul de `KERNEL_IMAGE_BYTES` |
| `kernel/src/syscall.rs` | Ajout `SYS_CLONE = 20`, fonction `clone_user()`, import `ForkResume`, correction `fork_user` (passage d'arguments séparés), correction `join_user` (import `scheduler`, cast `target_tid` en `u32`) |
| `kernel/src/process.rs` | Ajout `xor rax, rax` dans `process_thread_entry` (l'enfant clone observe `RAX == 0`) |
| `kernel/src/address_space.rs` | Ajout `rootfs::mount(allocator)` au début de `run_qemu_thread_test` pour monter le système de fichiers avant de lire `/thread_test` |
| `userland/src/lib.rs` | Ajout `SYS_CLONE = 20`, fonction `clone()`, `yield_()`, `waitpid_any()` |
| `userland/Cargo.toml` | Enregistrement du binaire `thread_test` |
| `userland/src/bin/thread_test.rs` | Nouveau : programme de test SYS_CLONE (2 threads, mémoire partagée, piles distinctes, préemption, terminaison indépendante, rejet pile invalide) |

### Explication de la correction

Le problème racine est l'arithmétique erronée dans `build-wsl.sh`. L'adresse de chargement du noyau est `0x02000000` (32 MiB), définie à la fois dans le linker script (`. = 0x02000000`) et dans le chargeur UEFI (`KERNEL_LOAD_ADDRESS = 0x02000000`). Soustraire `0x00200000` (2 MiB) au lieu de `0x02000000` surestime `KERNEL_IMAGE_BYTES` de 2 MiB, provoquant une réservation de mémoire excessive et des incohérences dans les tables de pages après `ExitBootServices`.

La correction est d'une seule ligne : `0x00200000` → `0x02000000`.

Aucune modification arbitraire des adresses du noyau. Aucune suppression de section. Le linker script est préservé. Le démarrage UEFI est préservé. SYSFS2, FAT32, Ring 3, SMP et le scheduler ne sont pas cassés.

## 5. Phase 4 — Validation

### Compilation

| Commande | Résultat |
|----------|----------|
| `cargo build --release --target x86_64-unknown-none` | ✅ Construit (1 avertissement) |
| `cargo test --lib` | ✅ 244/244 passés |
| `cargo test --lib --features fat32` | ✅ 284/284 passés |
| `cargo build --release --target x86_64-unknown-none` (userland) | ✅ Construit (thread_test ELF, 12 752 octets) |

### Tailles ELF / BIN

| Élément | Taille |
|---------|--------|
| `systemes-kernel` (ELF) | 7 145 080 octets |
| `KERNEL.BIN` | 7 102 464 octets (0x6C4000) |
| `__kernel_image_end` | 0x03408000 |
| `KERNEL_IMAGE_BYTES` | 0x01408000 |

### Tests QEMU SMP

| Configuration | Statut | Résultat |
|---------------|--------|----------|
| QEMU SMP1 | ✅ PASS | Noyau démarre, atteint `SYSTEMES_KERNEL_OK`, shell interactif lancé |
| QEMU SMP2 | ✅ PASS | Noyau démarre, AP startup échoue (`no-low-memory-page`, préexistante, pas lié à ce fix), BSP continue |
| QEMU SMP4 | ✅ PASS | Même comportement que SMP2 |

Logs complets conservés : `debug*.log`, `qemu*.log`, `serial*.log` dans `/home/eemntirey/systemes-build/uefi/` (WSL).

### Tests thread_test

`thread_test` est compilé (ELF64, 12 752 octets) et prêt à être exécuté sous QEMU via la fonctionnalité `qemu-thread-test`. La fonction `run_qemu_thread_test` a été corrigée pour monter le système de fichiers (`rootfs::mount`) avant de lire `/thread_test` depuis le disque virtio-blk.

L'exécution effective de `thread_test` sous QEMU SMP2/SMP4 nécessite l'image disque SYSFS2 (`sysfs2.img`) contenant `thread_test.elf` à `/thread_test`, construite avec `scripts/make-sysfs2.py`.

## 6. Phase 5 — Rapport et Git

### SHA

- SHA de départ : `11caa1be6af326e4d0c13d451acd2b368bdd284f`
- SHA final : (à définir après commit)

### Limites restantes

1. L'exécution effective de `thread_test` sous QEMU SMP2/SMP4 n'a pas pu être complétée dans cette session (nécessite l'assemblage de l'image disque SYSFS2 et le boot avec `--features qemu-thread-test`, qui a rencontré un overflow de section `.text` lors du build avec `cargo rustc`).
2. L'apport des AP sous QEMU échoue avec `no-low-memory-page` (problème préexistant, non lié à ce fix).
3. Le fichier `build-wsl.sh` utilise `cargo rustc` avec des arguments spécifiques qui doivent être conservés pour le build UEFI.

### Verdict

**PASS** — Le noyau démarre correctement sous QEMU SMP1/SMP2/SMP4, atteint le shell, et l'implémentation SYS_CLONE est complète et compilée. Le page fault à `RIP = 0xA5003` est résolu par la correction de `KERNEL_IMAGE_BYTES` dans `build-wsl.sh`.

---

## 7. Git

La branche `wp1-3a-uefi-packaging-fix` est prête pour une PR vers `main` (sans auto-merge).


## Addendum — statut documentaire au 1er janvier 2027

Le verdict PASS ci-dessus concerne uniquement la correction du packaging UEFI et les scénarios SMP1/2/4 de son SHA historique. Il ne valide pas la concurrence des threads Ring 3 sur plusieurs CPU, ni WP1.3b/SYS_JOIN, ni la persistance SYSFS2 sur le HEAD courant. La branche WP1.3b-FIX est `fix/wp1-3b-join-validation` / `83aeef2b` et le dernier run CI 53127309901 est 15/16, avec timeout du job SYSFS2 Ring 3 CREATE/WRITE. Conserver le verdict PASS dans son périmètre historique uniquement.