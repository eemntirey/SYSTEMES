# WP2.2-A — Audit des interfaces VFS et bloc-device existantes

Date : 2026-12-26
Révision : 11 (2026-12-26) — contre-revue Codex : alignement de la résolution LFN avec le simple case folding Unicode 15.1 ; LFN obligatoire pour les noms 8.3 à casse mixte ; troncature à zéro sans promesse d'atomicité secteur ; horodatages WrtTime/WrtDate actualisés après écrasement en place ; FSInfo primaire invalidé avant commit, aucune écriture FSInfo post-commit. Cas normatifs 28 à 30 ajoutés.
Branche : `feat/wp2-2-fat32`, créée depuis `main` à `c03992630e215c47d39390ea2c6a5a032ecf2f1c`.
Portée : audit en lecture seule du code existant. **Aucun code pilote n'est écrit dans WP2.2-A.**

Sources auditées : `kernel/src/vfs.rs`, `kernel/src/sysfs2_disk.rs`, `kernel/src/rootfs.rs`,
`kernel/src/virtio_blk.rs`, `kernel/src/syscall.rs`, `kernel/src/file_descriptors.rs`,
`kernel/src/sysfs2_journal.rs`, `docs/SYSCALL_ABI.md`, `docs/WP1_5B_SYSFS2_DESIGN.md`.

---

## 1. Couche bloc-device

### 1.1 Interface existante

`kernel/src/sysfs2_disk.rs` définit le contrat unique utilisé par les systèmes de fichiers :

| Élément | Définition | Usage FAT32 |
|---|---|---|
| `SECTOR_SIZE` | 512 octets | Compatible FAT32 en `BytsPerSec = 512` |
| `SectorDevice::capacity_sectors()` | nombre de secteurs du disque | Validation des limites du volume |
| `read_sector(lba, &mut [u8; 512])` | lecture synchrone d'un secteur | Lecture BPB, FAT, répertoires, données |
| `write_sector(lba, &[u8; 512])` | écriture synchrone d'un secteur | Écriture données, FAT, répertoires, FSInfo |
| (contrat d'E/S secteur, Révision 8) | `read_sector` remplit le tampon de 512 octets en cas de succès ; `write_sector` signale le résultat de la requête logique et ses erreurs | **Limite importante** : le succès de l'appel ne prouve pas qu'une coupure électrique ne peut pas déchirer le secteur. Le contrat logiciel, les tests `MemoryDisk` et les tests virtio-blk simulés ne démontrent pas la *power-fail atomicity* du support physique. Cette garantie exige une preuve documentée couvrant le périphérique et toute la chaîne de stockage réellement utilisés ; sans elle, aucun état « ancien ou nouveau » n'est promis après coupure (SPEC §5.2/§5.7, cas 12/17) |
| `flush()` | demande de durabilité | Barrière après chaque étape ordonnée |
| `BlockDeviceError` | `OutOfRange`, `Io`, `FlushUnsupported` | `FlushUnsupported` interdit de confirmer une écriture durable |

Implémentations :
- `VirtioBlkSectorDevice` : façade sûre sur `VirtioBlk` + `PhysicalFrameAllocator` (usage hôte/tests).
- `RootDiskSectorDevice` (dans `rootfs.rs`) : façade sur `RootDisk` qui possède `VirtioBlk`, une frame DMA réservée et `start_lba`. Exposée via `with_sysfs2_disk`.
- `MemoryDisk` : implémentations de test (dans `sysfs2_disk.rs`, `vfs.rs`, `sysfs2_journal.rs`).

### 1.2 Constat sur `virtio_blk.rs`

- Lecture et écriture synchrones, un secteur par requête, un seul anneau legacy/transitional.
- Une seule frame DMA est réservée au montage et réutilisée pour chaque requête.
- `flush()` existe et remonte `VirtioBlkError::UnsupportedRequest` si l'hôte ne le supporte pas.
- Le disque est découvert au démarrage ; pas de support de table de partitions, pas de numéro de périphérique, pas d'accès concurrent.
- Le démarrage ne fait aucune mise en cache disque : chaque `read_sector` est une requête réelle.

### 1.3 Contraintes pour FAT32

1. Le secteur logique est fixé à 512 octets. Un volume FAT32 avec `BytsPerSec` différent doit être rejeté.
2. Les I/O sont synchrones et coûteuses : la lecture doit rester sectorielle, sans charger toute l'image en mémoire.
3. Un seul disque et un seul écrivain : aucune exclusion entre deux propriétaires du disque n'est fournie par la couche bloc. L'exclusion viendra du verrou rootfs existant.
4. `flush()` peut échouer (`FlushUnsupported`). FAT32 doit alors refuser de publier une opération comme durable.
5. Le pilote FAT32 ne doit jamais écrire en dehors de `[start_lba, start_lba + volume_sectors)` et doit vérifier chaque addition avant usage.

---

## 2. Couche VFS

### 2.1 Structure actuelle

`Vfs<'a>` contient :

- `fs: Option<SimpleFs<'a>>` (SYSFS1, lecture seule, image empruntée `'static`) ;
- `sysfs2: Option<Vec<u8>>` (SYSFS2, image complète possédée en RAM) ;
- `root_inode`, une table de 16 handles (`OpenFile { handle, inode_index, offset }`), `next_handle`.

Chaque méthode (`open`, `read`, `read_dir`, `close`) branche explicitement sur `self.fs` puis `self.sysfs2`.
Les mutations persistantes ont des méthodes dédiées :

- `create_file_persistent`, `create_dir_persistent`, `remove_file_persistent`, `remove_empty_dir_persistent`, `truncate_file_persistent`, `write_persistent` ;
- chacune prend un `device: &mut D` et un `start_lba`, clone l'image SYSFS2, applique la mutation en mémoire, puis appelle `persist_mutation` (journal redo).

### 2.2 Contrat VFS réutilisable

| Contrat | Forme actuelle | Compatible FAT32 |
|---|---|---|
| `mount` / `mount_*` | montage unique, vérifie que la racine est un répertoire, refuse si des handles sont ouverts | Oui, via un nouveau `mount_fat32` |
| `open(path)` | chemin absolu, composants séparés par `/`, pas de `.` ni `..`, pas de composant vide | Oui |
| `read(handle, buf)` | lecture à l'offset courant, avance l'offset, EOF = `Ok(0)` | Oui |
| `read_dir(handle, buf)` | noms UTF-8 séparés par `\n`, offset de répertoire avancé, `BufferTooSmall` si un nom ne tient pas | Oui, avec la limite de taille de tampon |
| `close(handle)` | libère le slot | Oui |
| `create_dir_persistent` | crée un répertoire vide | Oui, création de répertoire FAT32 |
| `remove_file_persistent` | refuse si un handle ouvert référence la cible (`Busy`) | Oui, à conserver |
| `remove_empty_dir_persistent` | refuse un répertoire non vide et un handle ouvert | Oui |
| `truncate_file_persistent` | change la taille, remplit de zéros en croissance | Oui pour la taille ; allocation de clusters à définir |
| `write_persistent` | écrit à l'offset courant, avance l'offset seulement après commit | Oui ; le « commit » FAT32 est une publication ordonnée, sans journal |
| `VfsError` | 15 codes (dont `NotFound`, `AlreadyExists`, `DirectoryNotEmpty`, `Busy`, `NameTooLong`, `IoError`) | Oui, mapping à définir |

### 2.3 Limites et écarts actuels de la couche VFS

1. **Backends codés en dur.** `Vfs` ne connaît que `SimpleFs` (SYSFS1) et `Vec<u8>` (SYSFS2). Il n'existe pas de trait de système de fichiers. Ajouter un troisième backend exige soit un nouveau champ + branches, soit une abstraction interne. WP2.2-B doit choisir une option et la documenter.
2. **SYSFS2 est une image en RAM.** Le montage charge et valide toute l'image, plafonnée à 64 KiB (`MAX_ROOT_IMAGE_BYTES`). FAT32 ne peut pas suivre ce modèle : le volume est accédé secteur par secteur à travers `SectorDevice`.
3. **Écritures avec paramètres d'E/S explicites.** Les méthodes persistantes reçoivent `device` et `start_lba` à chaque appel. Pour FAT32, le VFS devra détenir ou recevoir le périphérique de la même manière, sous le verrou rootfs.
4. **Nom de composant limité à 46 octets** (`create_file_persistent`, `split_mutation_path`, `resolve_sysfs2_path`, `Sysfs2Error::InvalidName`) et **chemin syscall limité à 255 octets**. FAT32 accepte des noms LFN jusqu'à 255 unités UTF-16. La limite VFS actuelle est plus étroite et doit être traitée explicitement (voir spécification, §7).
5. **Pas de `seek` ni de `fsync` dans l'API VFS.** `SYS_*` n'expose ni l'un ni l'autre. Les écritures FAT32 se font à l'offset courant ; chaque opération persistante effectue ses propres barrières de flush.
6. **Pas de `rename`.** `VfsError` n'a pas de variante de renommage et `Vfs` n'a pas de méthode. Le renommage FAT32 est hors périmètre de WP2.2 sauf décision contraire.
7. **Montage unique à la racine.** Pas de table de montages, pas de point de montage. FAT32 remplace le montage racine unique ou s'ajoute comme backend sélectionné au démarrage.
8. **Pas d'ouverture avec flags.** `open` ne prend ni lecture/écriture ni création. Les mutations passent par des méthodes séparées (`create_*`, `write_persistent`). FAT32 doit respecter ce modèle, pas en inventer un autre.
9. **Identité des fichiers dans les handles VFS.** État actuel : `OpenFile` stocke `inode_index: u32`. Cible WP2.2-D : identité typée `FileId` — `FileId::Inode(u32)` pour SYSFS1/SYSFS2 et `FileId::Fat(FatFileRef)` pour FAT32 (SPEC §7.1, Révisions 3 et 5) — ou table de handles dédiée (variante alternative). Garantie : SYSFS1/SYSFS2 conservent leur identité actuelle (branches et tampons inchangés). Stabilité (SPEC §7.1, Révision 6) : les entrées de répertoire ne sont ni déplacées ni compactées, la suppression d'une entrée référencée est refusée tant qu'un handle l'utilise (`Busy`), et `FatFileRef` est relu à chaque opération. Ce point est structurant pour WP2.2-D.
10. **`read_dir` renvoie les noms dans l'ordre des entrées.** `.` et `..` ne sont pas exposés par SYSFS1/SYSFS2. FAT32 devra décider s'ils sont filtrés (proposition : oui, filtrés).
11. **`read_dir` de fichier / `read` de répertoire** : `NotADirectory` et `IsDirectory` existent déjà et doivent être conservés.

---

## 3. Couche rootfs et syscalls

### 3.1 `rootfs.rs`

- `mount(allocator)` découvre virtio-blk, lit le secteur 0 et choisit le format par magic : `SYSFS2` puis `SYSFS1`. Sinon échec non fatal (diagnostic, pas de panic).
- Les globals sont `ROOT: SpinLock<Option<Vfs<'static>>>` et `ROOT_DISK: SpinLock<Option<RootDisk>>`.
- Les helpers `create_sysfs2_file`, `write_sysfs2_file`, etc. sont **nommés SYSFS2 et appellent directement les méthodes SYSFS2**. Pour FAT32, il faudra des helpers neutres ou un aiguillage selon le backend monté, sans casser SYSFS2.
- `with_sysfs2_disk` prend `ROOT_DISK` à l'intérieur de `with_root` (ordre de verrouillage : `ROOT` puis `ROOT_DISK`). Ce même ordre devra être respecté par FAT32 pour éviter tout interblocage.
- Le disque n'est pas remis à zéro entre deux boots : la persistance dépend uniquement des écritures et `flush()`.

### 3.2 `syscall.rs`

- Numéros 0 à 13. Les chemins sont copiés dans un tampon noyau borné (255 octets), validés UTF-8 et absolus.
- `SYS_WRITE` sur fd ≥ 3 découpe l'écriture en blocs bornés (512 octets) et n'ajoute au compteur de bytes qu'après succès de chaque bloc.
- `SYS_OPEN` ne transporte aucun flag. `SYS_CREATE` crée un fichier vide. `SYS_TRUNCATE` change la taille. `SYS_UNLINK`/`SYS_RMDIR` suppriment.
- `ProcessFileTable` gère les descripteurs par processus (fd ≥ 3, 16 max) et référence des `FileHandle` VFS.
- Le mapping `VfsError → errno négatif` est centralisé ; FAT32 doit réutiliser les mêmes codes (`EIO`, `ENOTDIR`, `EISDIR`, `EEXIST`, `ENOTEMPTY`, `EBUSY`, `EINVAL`, `EMFILE`, `ENAMETOOLONG`, `ENODEV`, `ENOSPC` à ajouter si nécessaire).

---

## 4. Ce que FAT32 réutilise, adapte ou ne réutilise pas

| Élément | Décision | Raison |
|---|---|---|
| Trait `SectorDevice` | **Réutiliser tel quel** | Contrat minimal, 512 octets, flush explicite |
| `VirtioBlkSectorDevice` / `RootDiskSectorDevice` | **Réutiliser** | Déjà adaptés au dispositif réel et aux tests |
| `SectorDevice::flush` + gestion `FlushUnsupported` | **Réutiliser** | Base de la stratégie de durabilité sans journal |
| Journal redo `sysfs2_journal.rs` | **Ne pas réutiliser comme journal FAT32** | FAT32 n'a pas de journal ; le redo SYSFS2 est lié à son superbloc et à ses bitmaps. S'en servir reviendrait à promettre une atomicité que le format ne fournit pas |
| Validation d'arithmétique vérifiée (modèle SYSFS2) | **Réutiliser le principe** | Évite débordements et accès hors volume |
| `Vfs` : contrat `open/read/read_dir/close` et méthodes persistantes | **Adapter** | Le contrat est bon ; les branches backend et l'identité des fichiers doivent évoluer |
| SYSFS1/SYSFS2 | **Conserver intacts** | Aucune régression, tests existants maintenus |
| Modèle d'image en RAM | **Ne pas réutiliser** | FAT32 est accédé à la demande, volume potentiellement grand |
| Helpers `*_sysfs2_*` et détection par magic dans `rootfs.rs` | **Adapter** | Ajouter la détection FAT32 (après SYSFS2/SYSFS1) et des helpers neutres |
| Table `ProcessFileTable` et couche syscall | **Réutiliser** | Aucun changement d'ABI prévu par WP2.2 sauf si un errno manque |

---

## 5. Points à trancher avant tout code (entrées de la spécification)

1. **Abstraction du backend VFS** : nouveau champ `fat32` + branches vs trait interne. Recommandation : champ dédié pour WP2.2, sans refonte générale, afin de ne pas fragiliser SYSFS2.
2. **Identité d'un fichier FAT32 ouvert** : identité typée (SPEC §7.1 Révisions 3, 5 et 6) — variante `FileId::Fat(FatFileRef)` avec descripteur interne (entrée de répertoire parent + index dans le répertoire + premier cluster et taille relus à chaque opération), ou table de handles dédiée ; la variante `Inode` garde SYSFS1/SYSFS2 inchangés. **Stabilité de `FatFileRef` (Révision 6)** : il reste stable tant que le handle est ouvert — aucune entrée de répertoire n'est déplacée ni compactée par le pilote (croissance de répertoire par ajout en fin de chaîne, §4.4), la suppression d'une entrée référencée est refusée (`Busy`, §4.4), donc un slot supprimé ne peut pas être réutilisé pendant qu'un handle le référence ; taille et premier cluster sont relus à chaque opération, ce qui rend une troncature à zéro (retour `FstClus == 0`) et les changements de taille visibles sans invalider le descripteur. Un fichier ne peut pas être supprimé tant qu'un handle le référence (`Busy`, déjà en place).
3. **Accès au périphérique** : même schéma que SYSFS2 (`with_root` puis verrou disque, `start_lba` fourni). Le pilote FAT32 ne possède pas le périphérique.
4. **Limites de noms** : FAT32 accepte LFN (255 unités UTF-16). L'ABI syscall limite le chemin à 255 octets et le VFS à 46 octets par composant. WP2.2-C/D doivent fixer le comportement (rejet `ENAMETOOLONG` ou relèvement ciblé de la limite VFS) sans changer les règles SYSFS2.
5. **Cohérence sans journal** : stratégie d'ordre d'écriture et d'état après coupure, décrite dans `docs/WP2_2A_FAT32_SPEC.md` §5. Pas d'auto-réparation. Pas de prétention d'atomicité.
6. **Deux copies FAT, FSInfo, bit propre, secteur de boot de secours** : règles explicites dans la spécification (§5 et §6). Les indicateurs de l'entrée 1 sont traités séparément : `ClnShutBit` (bit 27) pilote l'état propre et est le seul mis à jour, selon l'ordre dédié de la copie de référence (marquage sale : FAT#0 d'abord ; rétablissement propre : FAT#0 en dernier, SPEC §5.4/§5.5, Révision 7) ; `HrdErrBit` (bit 26) est lu et préservé, jamais modifié, exposé comme `hard_error`, et `hard_error == true` impose la lecture seule par défaut, l'écriture n'étant réautorisée que par l'option dédiée et explicite `allow_hard_error` (jamais par `allow_unclean` seul, SPEC §5.5, Révisions 3 et 8). Barrière avant mutation : aucune mutation avant la réussite des deux écritures + flushes du marquage sale (SPEC §5.3, Révision 8).
7. **Détection au démarrage** : après `SYSFS2` et `SYSFS1`, lire le BPB et accepter un volume FAT32 seulement si la validation complète du BPB passe. Un disque FAT32 invalide ne doit pas empêcher un démarrage normal.
8. **Image de test** : générer une image FAT32 avec `mkfs.vfat -F 32` (déjà installé dans la CI via `dosfstools`) et `mtools` pour inspection. Un constructeur déterministe en Python peut compléter pour les tests unitaires hôtes hors outils externes.

---

## 6. Risques identifiés

| Risque | Impact | Mitigation prévue |
|---|---|---|
| Régression SYSFS2 | Perte de persistance/du journal | Branches séparées, tests SYSFS2 inchangés exécutés à chaque étape, helpers SYSFS2 non modifiés |
| Confusion journal SYSFS2 / FAT32 | Fausse garantie d'atomicité | Spécification §5 explicite : pas de journal, états post-coupure tabulés |
| Divergence des deux FAT après coupure | Volume non « chkdsk-clean » | Ordre d'écriture FAT1 puis FAT0 avant publication ; FAT0 seule source de lecture ; limite documentée |
| Volume trop gros pour le heap | Épuisement mémoire | Aucune image complète en RAM ; lectures sectorielles ; bornes sur les chaînes |
| Écritures bloquées par `FlushUnsupported` | Fausse durabilité | Échec de l'opération avant publication de l'entrée de répertoire |
| Noms LFN non UTF-8 | Erreur de lecture de répertoire | Politique de conversion et de rejet définie en spécification §6 |
| Démarrage cassé par disque FAT32 invalide | Boot non fatal requis | Échec de montage non fatal, comme SYSFS1/SYSFS2 |

---

## 7. Verdict de l'audit

- La couche `SectorDevice` est suffisante pour FAT32 sans modification du pilote virtio-blk.
- Le contrat VFS est réutilisable pour `open/read/read_dir/close` et pour les mutations existantes, mais FAT32 exige un champ backend dédié, une identité de fichier adaptée et une décision sur les limites de noms.
- SYSFS2 n'a pas à être modifié dans sa logique ; seuls `vfs.rs`, `rootfs.rs` et un nouveau module FAT32 doivent évoluer.
- Aucun élément existant ne fournit de journal FAT32 ni d'atomicité multi-secteurs. La stratégie de cohérence doit rester fondée sur l'ordre des écritures et `flush()`.

**Conclusion : WP2.2-A — corrections de contre-revue Révision 11 intégrées, validation finale requise.** La SPEC (Révisions 3 à 11) couvre désormais la résolution cohérente des noms LFN/8.3, la conservation de la casse mixte, les résultats indéterminés d'une écriture secteur non atomique, la mise à jour des horodatages d'écrasement et l'invalidation pré-commit du FSInfo advisory. Les cas normatifs 28 à 30 verrouillent ces comportements. WP2.2-B reste strictement en lecture seule et subordonnée à une revue complète sans finding non résolu et à une CI entièrement verte sur le HEAD final. Elle demeure dans une PR distincte, sans mutation FAT32, allocation, suppression ni intégration VFS.


## Addendum de portée — 1er janvier 2027

Ce rapport est un instantané historique de l'audit WP2.2-A effectué sur `feat/wp2-2-fat32` depuis `main` / `c0399263`. « Aucun code pilote n'est écrit dans WP2.2-A » décrit le périmètre de cette branche d'audit, pas l'état global ultérieur du dépôt. Un module FAT32 existe désormais derrière la feature Cargo `fat32`, et l'architecture de boot documente un montage FAT32 en lecture seule. Les résultats E2E FAT32 23/23 consignés dans le journal de campagne appartiennent à un arbre antérieur ; ils ne sont pas prouvés par le run CI 53127309901, qui n'a pas de job FAT32 dédié dans les résultats observés. Cette spécification d'interface reste une référence de conception, pas un état d'implémentation courant.