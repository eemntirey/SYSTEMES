# WP2.2-A — Spécification FAT32 lecture/écriture

Date : 2026-12-26
Révision : 1 (2026-12-26) — intégration des exigences de la revue : §9 restructuré (9.1–9.6), validation structurelle §2.1, ordres §5.2/§5.3, indicateurs §5.5. Révision : 2 (2026-12-26) — ajout du cycle de vie complet de `ClnShutBit` (§5.5) et du constat de compatibilité ABI pour `EROFS`/`ENOSPC` (§7.3), issus de la revue documentaire 2. Révision : 3 (2026-12-26) — intégration des corrections de la contre-revue : traitement séparé et politique explicite de `ClnShutBit`/`HrdErrBit` (§5.5, §9.1), LFN de longueur multiple de 13 sans terminateur (§4.2), borne supérieure `cluster_count + 1 < 0x0FFFFFF7` et rejet des valeurs réservées dans les chaînes (§2.1, §3), FSInfo invalide jamais écrit ; seul le secteur primaire `BPB_FSInfo` est tenu à jour, la copie physique dans la séquence de secours (`BkBootSec + 1`) reste intacte (§5.6, §2.1), rejet explicite des volumes sans FSInfo/secteur de secours (§2.1), identité de fichier FAT32 `FatFileRef` conservée sans impact SYSFS1/SYSFS2 (§7.1). Révision : 4 (2026-12-26) — intégration des corrections de la contre-revue ciblée (verdict WP2.2-A « changes requested », KQX-130) : détachement EOC du dernier cluster conservé avant libération de la queue à la troncature (§5.3), zéro-remplissage du trou entre l'ancienne fin de fichier et l'offset d'écriture (§5.3), ordre du marqueur LFN `0x40 | N` sur le premier slot physique, le plus éloigné de l'entrée courte (§4.2), fichier vide créé sans allocation (`FstClus == 0`, allocation au premier contenu écrit) (§5.3), `LstAccDt` laissé à zéro si la métadonnée de dernier accès n'est pas maintenue (§4.5), suppression de répertoire libérant toute sa chaîne de clusters (§4.4, §5.3), limite de 65 536 entrées par répertoire (§4.4), refus d'écriture/troncature sur les entrées `ATTR_READ_ONLY` (§4.1, §5.3, §7.3), résultat indéterminé de l'échec du flush final d'une mutation (§5.2, §5.7), écritures FSInfo conditionnées à la validation des signatures et des emplacements (§5.6), cas de test normatifs pour chaque constat (§11). Révision : 5 (2026-12-26) — intégration des corrections de la contre-revue ciblée Test Engineer : borne supérieure corrigée `last_cluster = cluster_count.checked_add(1)` avec `last_cluster <= 0x0FFFFFEF` (= `0x0FFFFFF0 − 1`), remplaçant la borne imprécise `cluster_count + 1 < 0x0FFFFFF7` qui autorisait la plage réservée §2.1 (deux endroits) et §3 ; frontières de la borne ajoutées aux critères de sortie B (§8) ; harmonisation de l'identité `FileId::{Inode, Fat}` (variante `Fat(FatFileRef)` désormais, remplaçant l'ancienne variante `Fat32`) §7.1 et §8/WP2.2-D ; `HrdErrBit` réaffirmé conforme et conservé tel quel (§5.5, §9.1). Révision : 6 (2026-12-26) — contre-revue favorable sur extraits (verdict WP2.2-A « favorable », WP2.2-B « validation conditionnelle ») : clarification de l'identité des fichiers dans les handles VFS de l'audit des interfaces (état actuel `inode_index` vs cible `FileId::{Inode, Fat}`, garantie SYSFS inchangée, §2.3 de l'audit) et définition de la stabilité de `FatFileRef` face aux modifications de répertoire et à la réutilisation des entrées supprimées (§7.1, audit §5 point 2). Révision : 7 (2026-12-26) — correction du cycle de vie de `ClnShutBit` (contre-revue, blocage critique : l'ordre FAT#1 puis FAT#0 du marquage sale laissait FAT#0 — copie de référence — propre après une coupure) : ordres **dédiés** de l'entrée 1, dérogeant à l'ordre ordinaire des entrées de chaînes — marquage sale : FAT#0 d'abord, flush, puis FAT#1, flush ; rétablissement propre : FAT#1 d'abord, flush, puis FAT#0 **en dernier**, flush (§5.4, §5.5) ; matrice de coupure des deux transitions, garantissant que FAT#0 ne prend la valeur propre qu'à la dernière étape du rétablissement (§5.5) ; hypothèse d'atomicité de chaque écriture secteur (512 octets) documentée comme fondement de la garantie « ancien ou nouvel état » du flush final (§5.2, §5.7, §11 cas 15–17) ; justification de la politique de montage de `HrdErrBit` (non-blocage en lecture seule, §5.5, §9.1). Révision : 8 (2026-12-26) — verrouillage des trois points restants de la contre-revue : barrière explicite « aucune mutation avant la réussite des deux écritures + flushes du marquage sale, sinon abandon » (§5.3, §5.5, §11 cas 18), **formulation précisée : en cas d'échec, aucune mutation de contenu ou de métadonnée de fichier n'a commencé, mais le volume peut conserver un indicateur de fermeture incorrecte (FAT#0 déjà marqué sale — c'est l'état attendu)** ; politique `HrdErrBit` corrigée — `hard_error == true` impose **lecture seule par défaut**, la réautorisation des écritures exige une option **dédiée et explicite** `allow_hard_error` (distincte de `allow_unclean`, cumulable), **risque de perte ou de corruption de données documenté (dérogation de politique, pas une garantie de récupération), `hard_error` conservé dans l'état VFS même après une session d'écriture réussie**, qui ne contourne jamais une erreur matérielle sans décision d'exploitant, cohérence préservée par les invariants (§5.5, §7.3, §9.1, §11 cas 1) ; garantie d'atomicité des écritures secteur **distinguée en contrat logiciel (exigence `SectorDevice::write_sector`) et garantie réelle du backend (test de conformité face à une coupure)** — sans cette preuve, le test 17 ne verrouille pas la promesse « ancien ou nouvel état », seule l'erreur remontée est contractuelle (§5.2, §5.7, §8, §11 cas 17). Révision : 9 (2026-12-26) — neutralisation des LFN orphelines, unicité du namespace LFN/8.3 par simple case folding Unicode 15.1, frontières de flush ClnShutBit et cas 21–23. Révision : 10 (2026-12-26) — troncature à zéro, croissance des répertoires, Media légal et divergence FAT sur chaîne référencée, cas 24–27. Révision : 11 (2026-12-26) — harmonisation case folding §4.3/§6, LFN pour casse mixte 8.3, co-écriture de troncature sans atomicité supposée, horodatages d'écrasement et invalidation FSInfo pré-commit, cas 28–30. Révision : 12 (2026-12-27) — rejet des espaces initiaux/finals LFN, décodage OEM CP437, mise à jour de `ATTR_ARCHIVE` et read-modify-write obligatoire pour toute écriture partielle de secteur, cas 31–33. Révision : 13 (2026-12-29) — case folding Unicode 15.1 appliqué aux noms courts après décodage CP437, et persistance préalable de `ATTR_ARCHIVE` avant toute écriture de données en place, cas 34–35. Révision : 14 (2026-12-29) — pré-marquage `ATTR_ARCHIVE` également pour les extensions avec allocation, taille maximale de cluster limitée à 32 KiB, cas 36–37.
Branche : `feat/wp2-2-fat32`, depuis `main` à `c03992630e215c47d39390ea2c6a5a032ecf2f1c`.
Statut : spécification à valider avant WP2.2-B — décisions §9 validées en revue (2026-12-26) ; les constats de la contre-revue ciblée sont intégrés en Révision 4 (§11, cas de test normatifs), la correction de la borne + harmonisation `FileId` en Révision 5, la clarification de l'identité des handles + stabilité de `FatFileRef` en Révision 6, la correction du cycle de vie de `ClnShutBit` (ordres des copies FAT, matrice de coupure, hypothèse d'atomicité des secteurs) en Révision 7, et le verrouillage des trois points restants (barrière avant mutation, politique `HrdErrBit` — lecture seule par défaut sur `hard_error`, option dédiée `allow_hard_error` —, atomicité sectorielle conditionnée au contrat `SectorDevice`) en Révision 8 (contre-revue Test Engineer : « ordre FAT cohérent sous conditions ; validation finale suspendue jusqu'à ces verrouillages »), en attente de la vérification ciblée finale et de la levée du blocage de WP2.2-B. Aucun code pilote dans ce document, aucun changement de code.
Documents liés : `docs/WP2_2A_FAT32_AUDIT_INTERFACES.md`, `docs/WP1_5B_SYSFS2_DESIGN.md`, `docs/SYSCALL_ABI.md`.

---

## 1. Périmètre et unités

- FAT32 lecture/écriture sur un disque virtio-blk exposé par `SectorDevice` (secteurs de 512 octets).
- Le volume commence au LBA `start_lba` (0 pour WP2.2). La découverte de partitions (MBR/GPT) est hors périmètre.
- Tous les entiers on-disk sont little-endian. Toute addition, multiplication et conversion d'index est vérifiée avant usage ; un débordement rend le volume ou l'opération invalide.
- Seuls les volumes FAT32 sont acceptés. FAT12 et FAT16 sont rejetés (voir §3).
- Pas de journal transactionnel : FAT32 n'en a pas. La cohérence repose sur l'ordre des écritures et `flush()` (§5). Le journal redo SYSFS2 n'est pas réutilisé.
- Périmètre fonctionnel : montage, lecture de fichiers et répertoires, noms courts 8.3 et noms longs LFN, création de fichier, écriture (écrasement et extension), troncature, création/suppression de fichier et de répertoire vide. Hors périmètre : `rename`, attributs avancés, ACL, `fsync` utilisateur, `exec` depuis FAT32, partitions, volumes > limites du pilote.

---

## 2. Structure on-disk attendue

| Région | Localisation | Remarque |
|---|---|---|
| Secteur de boot (BPB) | LBA `start + 0` | Secteur de secours à `BkBootSec` |
| Secteur FSInfo | LBA `start + BPB_FSInfo` | Information **non fiable**, voir §5.6 ; copie physique dans la séquence de secours à `start + BkBootSec + 1`, non maintenue à jour |
| FAT #0 | LBA `start + RsvdSecCnt` | Source de vérité en lecture |
| FAT #1 | LBA `start + RsvdSecCnt + FATSz32` | Copie miroir |
| Répertoire racine | Chaîne de clusters à partir de `RootClus` | Pas de zone fixe en FAT32 |
| Zone de données | LBA `start + RsvdSecCnt + NumFATs * FATSz32` | Cluster `n` commence au LBA `data_start + (n - 2) * SecPerClus` |

Nom du secteur de boot : `BS`, taille 512 octets. Le pilote lit `BS` au montage, puis valide le BPB avant toute autre lecture.

### 2.1 Champs BPB utilisés (offsets dans le secteur de boot)

| Offset | Taille | Champ | Règle de validation |
|---:|---:|---|---|
| 0 | 3 | saut (`jump boot`) | opcode `0xEB` ou `0xE9` (secteur de boot FAT valide) |
| 11 | 2 | `BytsPerSec` | exactement 512 |
| 13 | 1 | `SecPerClus` | puissance de 2 dans `1..=64` ; avec `BytsPerSec = 512`, taille de cluster ≤ 32 KiB |
| 14 | 2 | `RsvdSecCnt` | ≥ 1 ; doit contenir `FSInfo` et la séquence de secours de 3 secteurs commençant à `BkBootSec` |
| 16 | 1 | `NumFATs` | exactement 2 |
| 17 | 2 | `RootEntCnt` | exactement 0 |
| 19 | 2 | `TotSec16` | exactement 0 |
| 21 | 1 | `Media` | doit être `0xF0` ou dans `0xF8..=0xFF`, puis égaler l'octet bas de `FAT[0]` ; toute autre valeur est `InvalidBootSector` |
| 22 | 2 | `FATSz16` | exactement 0 |
| 32 | 4 | `TotSec32` | > 0 ; fin du volume ≤ `capacity_sectors()` |
| 36 | 4 | `FATSz32` | > 0 ; capacité FAT ≥ `cluster_count + 2` |
| 40 | 2 | `ExtFlags` | bit 7 (miroir désactivé) = 0, sinon volume rejeté |
| 42 | 2 | `FSVer` | exactement 0 |
| 44 | 4 | `RootClus` | `2 <= RootClus < cluster_count + 2` |
| 48 | 2 | `FSInfo` | obligatoire (> 0), dans le secteur réservé, < `RsvdSecCnt` ; volume sans FSInfo → `UnsupportedGeometry` |
| 50 | 2 | `BkBootSec` | obligatoire (> 0), dans le secteur réservé, `BkBootSec + 2 < RsvdSecCnt`, ≠ `FSInfo` ; volume sans secteur de secours → `UnsupportedGeometry` |
| 510 | 2 | signature | `0x55AA` |

Formules (avec arithmétique vérifiée) :
- `fat_lba = start + RsvdSecCnt`
- `data_start = start + RsvdSecCnt + NumFATs * FATSz32`
- `cluster_count = (TotSec32 - RsvdSecCnt - NumFATs * FATSz32) / SecPerClus`
- `end_lba = start + TotSec32 ≤ capacity_sectors()`

**Écart assumé par rapport à la règle Microsoft** : la règle « FAT32 si `cluster_count >= 65525` » n'est pas imposée, car `mkfs.vfat -F 32` produit des volumes FAT32 valides avec moins de clusters. Le pilote se fonde sur la structure BPB (`FATSz16 == 0`, `FATSz32 > 0`, `RootEntCnt == 0`). `cluster_count` doit être ≥ 1 et **`last_cluster = cluster_count.checked_add(1)`** (calcul en arithmétique vérifiée ; tout débordement → `InvalidBootSector`) **avec `last_cluster <= 0x0FFFFFEF`** (= `0x0FFFFFF0 − 1`, correction Révision 5) : le dernier numéro de cluster du volume reste strictement en deçà de la première valeur réservée `0x0FFFFFF0` ; la plage valide `[2, last_cluster]` n'entre jamais dans `0x0FFFFFF0..0x0FFFFFF6` (Réservé), `0x0FFFFFF7` (mauvais cluster) ni les EOC `≥ 0x0FFFFFF8` (§3).

**Validation structurelle stricte (conditions validées, décision §9.3)** — en plus du tableau ci-dessus, le montage refuse le volume si l'un des contrôles suivants échoue :

- Champs structurels exclusivement FAT32 : `RootEntCnt == 0`, `FATSz16 == 0`, `TotSec16 == 0` et `FATSz32 != 0` (non nul) ; toute autre combinaison → `UnsupportedGeometry`.
- `FSVer` supporté : exactement 0 ; variante inconnue → `UnsupportedGeometry`.
- `RootClus` dans les limites du volume : `2 <= RootClus < cluster_count + 2` ; `RootClus == 0` ou `1` → `InvalidBootSector`.
- Capacité de la FAT suffisante pour représenter tous les clusters : `FATSz32 * 128 >= cluster_count + 2` (4 octets par entrée, 128 entrées par secteur ; équivalent à `FATSz32 * 512 / 4 >= cluster_count + 2`). Capacité insuffisante → `InvalidBootSector`.
- Limite supérieure des numéros de clusters : `last_cluster = cluster_count.checked_add(1)` (arithmétique vérifiée ; tout débordement → `InvalidBootSector`) et `last_cluster <= 0x0FFFFFEF` (= `0x0FFFFFF0 − 1`) : le dernier numéro de cluster du volume reste strictement en deçà de la première valeur réservée `0x0FFFFFF0`, donc la plage valide `[2, last_cluster]` n'entre jamais dans les valeurs réservées `0x0FFFFFF0..0x0FFFFFF6`, qui sont réservées et doivent être rejetées dans les chaînes (§3). Violation (`last_cluster > 0x0FFFFFEF` ou débordement de `checked_add`) → volume rejeté au montage (`InvalidBootSector`).
- Cohérence des secteurs réservés : `RsvdSecCnt >= 4`, `FSInfo > 0`, `BkBootSec > 0`, `FSInfo < RsvdSecCnt`, `BkBootSec.checked_add(2) < RsvdSecCnt`, `FSInfo != BkBootSec`, `FSInfo != BkBootSec + 1`, `FSInfo != BkBootSec + 2` — le FSInfo primaire et les trois secteurs de la séquence de secours sont dans la zone réservée et ne se chevauchent pas. La copie FSInfo de secours est au secteur `BkBootSec + 1`, mais elle n'est pas utilisée ni maintenue à jour (§5.6). **Profil imposé (rejet explicite)** : un volume FAT32 sans secteur de secours (`BkBootSec == 0`) ou sans FSInfo (`FSInfo == 0`) est rejeté au montage (`UnsupportedGeometry`) ; ces champs sont obligatoires pour WP2.2, ce qui documente explicitement le rejet des volumes qui n'ont ni `BkBootSec` ni `FSInfo` (profil non supporté).
- Cohérence des copies FAT et des limites du volume : `RsvdSecCnt + NumFATs * FATSz32 < TotSec32` (au moins un secteur de données) et `TotSec32 <= capacity_sectors() - start_lba` ; bornes `end_lba <= capacity_sectors()` ; `data_start + cluster_count * SecPerClus <= end_lba` ; aucun chevauchement entre les régions (secteur de boot/FSInfo, copies FAT, zone de données).
- Rejet des débordements arithmétiques et des plages disque invalides (déjà mentionné §1, rappelé ici) : toutes les additions et multiplications (offsets LBA, tailles en octets, index de clusters) sont calculées en arithmétique vérifiée (`checked_add`, `checked_mul`, `checked_div`) ; tout débordement ou plage disque invalide rejette le volume (`InvalidGeometry` / `VolumeTooLarge`). Aucune plage ne doit dépasser `[start_lba, start_lba + TotSec32)`.

**Garde anti-confusion FAT12/FAT16** : l'acceptation d'un petit volume FAT32 (`cluster_count < 65525`) ne doit jamais conduire à accepter une structure FAT12/FAT16 mal interprétée comme FAT32 : l'ensemble des champs structurels (`RootEntCnt == 0`, `FATSz16 == 0`, `FATSz32 > 0`, `TotSec16 == 0`, zone de données non vide) doit correspondre exclusivement à la structure FAT32 ; toute ambiguïté entraîne le rejet (`UnsupportedGeometry`).

### 2.2 Validation du secteur de secours

- Le secteur `start + BkBootSec` doit contenir une signature `0x55AA` et les champs critiques (`BytsPerSec` à `RootClus`, soit offsets 11..48) identiques au secteur primaire.
- En cas de divergence : volume rejeté au montage (`InvalidBootSector`). Pas de choix automatique d'une copie.
- Le pilote ne modifie jamais le BPB ni le secteur de secours. Les champs de géométrie sont immuables après formatage.

### 2.3 Erreurs de montage

`InvalidGeometry`, `InvalidBootSector`, `SignatureMismatch`, `UnsupportedGeometry` (secteur ≠ 512, miroir FAT désactivé, FAT12/16), `VolumeTooLarge`, `UncleanVolume` (montage inscriptible demandé sur volume marqué sale, §5.5). Un échec de montage est non fatal pour le démarrage, comme SYSFS1/SYSFS2.

---

## 3. Entrées FAT et chaînes de clusters

- Entrée = 32 bits ; les 28 bits bas portent la valeur, les 4 bits hauts sont réservés et **préservés** à l'écriture.
- `FAT[0]` : `0x0FFFFFxx` où `xx` = `Media`. `FAT[1]` (entrée 1) : bits 31..28 réservés et préservés, bit 27 = `ClnShutBit` (1 = arrêt propre, 0 = volume non propre), bit 26 = `HrdErrBit` (1 = aucune erreur matérielle signalée, 0 = erreur matérielle signalée), bits 25..0 = EOC. Le pilote lit ces bits dans FAT#0, ne modifie jamais `HrdErrBit` et ne met à jour que `ClnShutBit` (§5.5).
- Cluster valide : `2 <= c < cluster_count + 2`. La borne §2.1 (`last_cluster = cluster_count + 1 <= 0x0FFFFFEF`) garantit qu'aucun cluster valide n'entre dans la plage réservée.
- Valeurs : `0x00000000` libre, `0x0FFFFFF7` mauvais cluster, `>= 0x0FFFFFF8` fin de chaîne (EOC). **Valeurs réservées : `0x0FFFFFF0..0x0FFFFFF6`. Toute entrée de chaîne dans cette plage rend la chaîne invalide (`CorruptChain`) ; elles ne sont ni des numéros de cluster, ni une fin de chaîne.**
- **Toute chaîne est parcourue avec un compteur de clusters visités borné par `cluster_count`.** Une boucle ou un dépassement rend la chaîne invalide (`CorruptChain`), jamais une boucle infinie.
- Le démarrage de cluster stocké dans une entrée de répertoire est sur 32 bits (`FstClusHI << 16 | FstClusLO`) ; seuls les 28 bits bas sont significatifs.
- Un fichier vide a `FstClus == 0` et `FileSize == 0`. Un fichier non vide a `FstClus >= 2` et une chaîne cohérente avec `ceil(FileSize / cluster_bytes)` clusters en lecture ; au-delà, le contenu n'est pas lu.
- Un répertoire a toujours une chaîne non vide ; son champ `FileSize` est ignoré (il vaut 0 sur FAT32).
- `DIR_FileSize` est un entier non signé de 32 bits : un fichier FAT32 ne dépasse pas `u32::MAX` octets. Toute écriture ou troncature calcule la nouvelle taille et `offset + longueur` en arithmétique vérifiée ; si le résultat dépasse `u32::MAX` ou déborde, l'opération échoue (`NoSpace`/`ENOSPC`) **avant toute écriture disque**. Aucun cast tronquant ni retour à zéro n'est permis.

---

## 4. Répertoires, noms courts 8.3 et noms longs LFN

### 4.1 Entrée courte (32 octets)

| Offset | Taille | Champ |
|---:|---:|---|
| 0 | 11 | nom 8.3 (base 8, extension 3), complété par `0x20` |
| 11 | 1 | attribut (bit 0 lecture seule, bit 1 caché, bit 2 système, bit 3 volume, bit 4 répertoire, bit 5 archive) |
| 12 | 1 | casse 8.3 : bit 3 (0x08) base en minuscules, bit 4 (0x10) extension en minuscules |
| 13..19 | 7 | sous-secondes de création, heure/date de création et date de dernier accès |
| 20 | 2 | `FstClusHI` |
| 22..25 | 4 | heure/date de modification |
| 26 | 2 | `FstClusLO` |
| 28 | 4 | `FileSize` (octets) |

- `0x00` en premier octet : fin du répertoire, aucun slot après n'est significatif jusqu'à la fin du cluster.
- `0xE5` : entrée supprimée, slot réutilisable.
- `0x05` en premier octet vaut un octet réel `0xE5` pour le nom 8.3.
- Entrée de volume (`attr & 0x08`, hors LFN) : ignorée à la lecture et jamais réutilisée.
- **`ATTR_READ_ONLY` (bit 0, attribut lecture seule, correction Révision 4)** : sur un fichier ordinaire, lecture autorisée mais écriture, extension, troncature et suppression refusées (`AccessDenied` → `EACCES`, voir §7.3). Sur un répertoire, cet attribut ne bloque pas la création ni la suppression de ses enfants ; il interdit la suppression du répertoire lui-même. Le pilote n'efface jamais l'attribut. Cette distinction évite d'appliquer à tort la sémantique d'un fichier ordinaire au conteneur répertoire.
- Un **sous-répertoire non racine** commence par `.` et `..` ; le répertoire racine FAT32 ne contient pas ces deux entrées. Pour `..`, `FstClus == 0` signifie que le parent est la racine. Le pilote écrit `.` et `..` à la création d'un sous-répertoire et les filtre de `read_dir`.

### 4.2 Entrées LFN

- Attribut `0x0F` (lecture seule + caché + système + volume), `type == 0`, `FstClus == 0`.
- Chaque entrée porte 13 unités UTF-16 : `Name1` (5) à l'offset 1, `Name2` (6) à 14, `Name3` (2) à 28.
- `Ord` : numéro de séquence ; le slot physique le plus éloigné de l'entrée courte porte `0x40 | N` (dernier numéro de séquence, premier fragment du nom) ; les ordres décroissent (`N-1 … 1`) vers l'entrée courte, le slot adjacent à l'entrée courte portant `1` (dernier fragment).
- `Checksum` : somme sur les 11 octets du nom 8.3 : `sum = ((sum & 1) << 7) + (sum >> 1) + octet`, modulo 256. Toutes les entrées LFN d'un nom ont le même checksum et il doit égaler celui de l'entrée courte qui suit.
- Validation d'une chaîne LFN : séquence complète sans trou, dernier bit `0x40` présent sur la première entrée physique, `Ord` cohérent, longueur totale ≤ 255 unités, aucun code de contrôle `0x0001..0x001F`, aucun caractère interdit `" * / : < > ? \ |`, aucun espace initial ou final, pas de point final, pas de nom `.` ou `..`. **Terminaison (correction Révision 3) : le terminateur `0x0000` suivi de `0xFFFF` de remplissage n'est requis que lorsque le dernier segment ne remplit pas ses 13 unités. Si la longueur du nom est un multiple exact de 13 unités, le dernier segment contient 13 unités de nom et est valide sans terminateur.** Une chaîne invalide rend l'entrée ignorée en lecture (jamais interprétée partiellement) et n'est jamais réutilisée telle quelle à l'écriture.
- **Décodage UTF-16 → UTF-8** : WP2.2 accepte l'ASCII et le BMP hors paires de substitution non appariées. Un nom contenant une unité invalide est ignoré à `read_dir` (entrée absente) et ne peut pas être ciblé par un chemin. Aucun remplacement silencieux.
- **Encodage UTF-8 → UTF-16** : tout nom de fichier créé doit être convertible en unités UTF-16 valides, longueur ≤ 255 unités, sans caractère interdit. Sinon `InvalidName` / `ENAMETOOLONG`. **À l'écriture, la règle de terminaison est symétrique de la lecture : si la longueur est un multiple exact de 13, le dernier segment est entièrement occupé par le nom et n'est pas terminé par `0x0000` ; sinon le dernier segment est terminé par `0x0000` puis rempli de `0xFFFF`.**

### 4.3 Génération du nom 8.3 et unicité

- Un nom purement 8.3 valide (base 1..8, extension 0..3, caractères autorisés) est écrit sans LFN uniquement si la casse de chaque composant est représentable par les bits NTRes : composant entièrement en majuscules ou entièrement en minuscules (bit correspondant activé pour le composant minuscule).
- Si la base ou l'extension contient une casse mixte, les bits NTRes ne peuvent pas préserver la graphie : générer un alias 8.3 unique et publier le nom original dans des entrées LFN, même si ses caractères tiennent dans le format 8.3.
- Pour tout autre nom, génération d'un alias 8.3 (premiers caractères significatifs, `~N` numérique) + entrées LFN. L'alias est vérifié unique dans le répertoire ; en cas de collision, `N` est incrémenté. Rejet si l'alias ne peut pas être rendu unique.
- **Comparaison et unicité du namespace (LFN + 8.3)** : toute recherche et tout contrôle de doublon est insensible à la casse selon le *simple case folding* Unicode 15.1 (table C/S, sans normalisation canonique). La même comparaison s'applique entre le nom LFN demandé et les noms LFN **et alias 8.3** déjà présents, ainsi qu'entre l'alias 8.3 généré et les noms LFN et alias déjà présents. Pour une entrée courte 8.3 sans LFN, reconstruire d'abord le nom OEM : interpréter le premier octet `0x05` comme `0xE5`, décoder les octets du nom et de l'extension en CP437, puis retirer uniquement le remplissage `0x20` final de chaque composant. Appliquer ensuite **la même table Unicode 15.1 C/S de simple case folding** aux caractères Unicode obtenus, exactement comme pour les LFN ; la comparaison ASCII seule est insuffisante. Les indicateurs NTRes de casse (`0x08` base, `0x10` extension) ne concernent que le rendu de casse des caractères ASCII de la base et de l'extension selon les règles FAT ; ils ne remplacent pas le case folding. Ainsi, les octets CP437 `0x8E` (`Ä`) et `0x84` (`ä`) d'un nom court sont équivalents pour la recherche et la détection de doublons. Les collisions LFN↔LFN, LFN↔alias et alias↔alias sont refusées avant toute écriture. La graphie originale d'une entrée existante est conservée et affichée ; la comparaison ne renomme jamais un fichier. Aucun auto-détecteur de page OEM n'est prévu. Un LFN valide reste le nom d'affichage prioritaire.
- **Pas de normalisation Unicode** : deux chaînes canoniquement équivalentes mais encodées différemment restent distinctes si leur simple case folding ne produit pas la même séquence. Les tables de case folding utilisées par le pilote doivent être figées à Unicode 15.1 afin que le comportement ne dépende pas de la version de l'outilchain.
- Le pilote ne modifie pas la casse d'un nom existant. Si un nom 8.3 valide contient une casse mixte dans sa base ou son extension (casse que les bits NTRes ne peuvent pas représenter), il doit être publié avec un LFN afin de préserver exactement la graphie d'origine ; l'alias 8.3 reste dans la casse conventionnelle. Les noms 8.3 sans LFN ne sont utilisés que lorsque chaque composant est entièrement en majuscules ou entièrement en minuscules (bits NTRes appliqués par composant).

### 4.4 Opérations de répertoire

- **Création de répertoire** : choisir un cluster libre, écrire des zéros dans le cluster (flush), l'initialiser (`.` vers lui-même, `..` vers le parent ou 0 si racine, reste à 0x00) (flush), attacher le cluster dans les FAT (§5.4), puis publier l'entrée dans le parent (§5.3).
- **Suppression de fichier** : refusée si un handle VFS ouvert référence l'entrée (`Busy`). Marquer l'entrée courte `0xE5` et la flusher avant de nettoyer les entrées LFN ; libérer ensuite la chaîne dans les FAT (§5.3).
- **Suppression de répertoire** : uniquement s'il ne contient que `.` et `..`. Même ordre : marquer l'entrée courte du parent `0xE5` et la flusher, nettoyer ensuite les entrées LFN, puis libérer toute la chaîne de clusters du répertoire (parcours borné, §3 — pas seulement son premier cluster) (§5.3).
- **Croissance d'un répertoire** : quand la recherche d'un slot libre échoue, allouer un nouveau cluster, le mettre à zéro, l'attacher à la chaîne du répertoire dans les FAT, flush, puis utiliser ses slots. La fin logique `0x00` doit rester présente après le dernier nom. **Un répertoire est limité à 65 536 entrées (2^16, slots de 32 octets) ; à la limite, toute création d'entrée supplémentaire (fichier, dossier, LFN) échoue avec `NoSpace`/`ENOSPC` (§7.3) sans déclencher d'allocation.**

### 4.5 Horodatages

- Source : `rtc::now_epoch_seconds()` (`kernel/src/rtc.rs:310`), epoch Unix **UTC**. Le noyau n'a pas de notion de fuseau horaire : les champs FAT sont écrits en UTC, sans conversion.
- Conversion epoch → format FAT (résolution 2 s pour l'heure) : `date = ((année − 1980) << 9) | (mois << 5) | jour`, `heure = (h << 11) | (min << 5) | (sec / 2)`.
- Epoch hors de la plage FAT32 (avant 1980-01-01 ou après 2107-12-31) ou RTC indisponible (`None`) : champs écrits à zéro (valeur « inconnue » acceptée par FAT32). Jamais de panic, jamais de refus d'opération pour un horodatage manquant.
- Champs renseignés : création (`CrtTime`/`CrtDate`) à la création de l'entrée ; modification (`WrtTime`/`WrtDate`) à chaque écriture de données ou de métadonnées de l'entrée. **`LstAccDt` (dernier accès) laissé à zéro** (correction Révision 4) : le pilote ne maintient pas la métadonnée de dernier accès, le champ n'est renseigné ni à la création ni ensuite.
- **Une lecture ne modifie jamais le disque** : `LstAccDt` n'est pas actualisé lors des lectures (pas d'écriture cachée derrière une opération de lecture, conformément au principe §5.1).
- Informatif uniquement : aucune logique du pilote (allocation, cohérence, décision de montage, détection de conflit) ne dépend d'un horodatage.

---

## 5. Cohérence, ordre des écritures et récupération après coupure

### 5.1 Principe

FAT32 n'a pas de journal. Le pilote **ne garantit ni atomicité multi-secteurs ni cohérence après coupure sans perte possible**. Il garantit en revanche :
- qu'aucune donnée ou métadonnée n'est publiée comme visible avant que les secteurs dont elle dépend ne soient écrits et flusheés ;
- que chaque opération suit un ordre fixe et testable ;
- que le montage ne tente jamais de réparation destructive.

**Point de commit = publication de l'entrée courte 8.3** (ou mise à jour de sa taille), après flush des données et des FAT. Pour une création avec LFN, toutes les entrées LFN sont écrites et flusheées **avant** l'entrée courte ; l'entrée courte est écrite en dernier et son écriture est le marqueur de publication. Pour une suppression, l'entrée courte est marquée supprimée (`0xE5`) et flusheée **avant** le nettoyage des entrées LFN et la libération de la chaîne. Avant le commit, l'ancien état reste visible ; après le commit, le nouveau nom/état est publié. Une coupure entre deux étapes produit les états listés au §5.7.

### 5.2 Barrières de flush et erreurs disque

Chaque étape « flush » appelle `SectorDevice::flush()` et vérifie le résultat. Toute modification d'une plage inférieure à 512 octets (données non alignées, entrée de répertoire de 32 octets, entrée FAT ou champs FSInfo) impose un read-modify-write : lire le secteur complet, modifier uniquement la plage visée, puis réécrire le secteur complet. Tous les octets hors plage doivent rester identiques ; une écriture partielle ne doit jamais reconstruire le secteur à partir des seuls nouveaux octets. Si une lecture, une écriture ou `flush()` retourne une erreur (dont `FlushUnsupported`), l'opération échoue avec `DurabilityUnsupported`/`IoError`, et aucune écriture ultérieure de l'opération n'est tentée. Le handle VFS n'avance pas son offset (règle déjà appliquée par `Vfs::write_persistent`). Une erreur disque n'est jamais présentée comme un succès (§5.8).

**Échec de l'écriture ou du flush du secteur de commit (résultat indéterminé)** : le point de commit est l'écriture de l'entrée courte 8.3 ou de sa taille. Si `write_sector` retourne une erreur après émission de la requête, cette erreur ne prouve pas que le secteur est resté inchangé : l'écriture peut ne pas avoir eu lieu, avoir été appliquée, ou avoir été déchirée. Si l'écriture retourne `Ok(())` mais que le `flush()` final échoue, le secteur de commit peut déjà être visible malgré l'erreur. Dans les deux cas, le pilote retourne toujours l'erreur (jamais un succès) et n'émet aucune écriture ultérieure. **Sans preuve indépendante de *power-fail atomicity*** (§5.2), l'état après coupure est indéterminé et le secteur peut être partiellement écrit ; aucun test ne doit exiger l'ancien ou le nouvel état ni l'absence de secteur déchiré. Avec cette garantie physique établie, et seulement si les prérequis ont été flusheés et le marqueur publié en dernier, le secteur de commit est ancien ou nouveau (§5.7, cas 12/17).

**Distinction entre complétion d'API et atomicité face à une coupure (précision de contre-revue, Révision 8)** : le retour `Ok(())` de `SectorDevice::write_sector` signifie que la requête logique d'écriture du secteur a été menée à son terme selon le contrat logiciel ; il **ne prouve pas** qu'une coupure électrique ne peut pas déchirer l'écriture. Trois niveaux doivent rester distincts : (1) le **contrat logiciel** définit les résultats et erreurs de l'appel, sans présumer d'une atomicité physique ; (2) les tests `MemoryDisk`, les injections de panne et les tests de la couche virtio-blk vérifient uniquement le comportement logiciel dans le modèle de panne simulé — ils ne démontrent pas l'atomicité du support réel ; (3) une garantie de *power-fail atomicity* exige une garantie documentée du périphérique et de toute la chaîne de stockage, ainsi qu'une qualification adaptée du matériel utilisé. Une simulation logicielle, même exhaustive dans son modèle, ne constitue pas cette preuve physique. **Tant que cette garantie réelle n'est pas établie pour le backend et le support concernés, une coupure peut laisser un secteur partiellement écrit : la SPEC ne promet alors ni ancien ni nouvel état du secteur.** Seule la remontée de l'erreur par l'API est contractuelle (§5.7, §8, §11 cas 12 et 17).

**Ordre de sécurité pour toute allocation (zéro-remplissage avant FAT, obligatoire)** — ordre imposé par la revue :
1. Choisir les clusters libres en lisant la FAT#0, **sans les marquer**.
2. Écrire des zéros dans tous les secteurs de ces clusters.
3. Effectuer le flush requis.
4. Mettre à jour les entrées FAT : FAT#1, flush, puis FAT#0, flush (invariant Copies FAT, §5.4).
5. Publier l'entrée de répertoire, flush. **Commit.**
6. Confirmer le succès de l'opération.

Pour une opération avec données (extension de fichier), l'écriture des données et son flush interviennent après l'étape 4 (FAT) et avant l'étape 5 (publication), voir §5.3.

Un fichier nouvellement créé ne doit jamais pouvoir lire les anciennes données de clusters précédemment libérés : les clusters sont zéro-remplis et flusheés avant toute marque FAT ou publication.

### 5.3 Ordres normatifs par opération

**Ordre de publication LFN (marqueur de commit)** : pour toute création ou publication d'un nom avec LFN, écrire les slots LFN en premier, effectuer un `flush()`, puis écrire l'entrée courte 8.3 en dernier et effectuer un second `flush()` ; l'entrée courte est le marqueur de commit. Sans LFN, l'entrée courte seule est écrite puis flusheée. Pour toute suppression avec LFN, marquer l'entrée courte `0xE5` en premier et la flusher (commit de suppression), puis marquer les slots LFN `0xE5` et flusher avant de libérer la chaîne FAT. Une coupure avant le commit de création ne rend aucun nom visible ; elle peut laisser des entrées LFN orphelines et, si des clusters avaient déjà été alloués, des clusters orphelins zéro-remplis (perte d'espace, sans fuite de l'ancien contenu). Une coupure après le commit de suppression peut laisser des LFN orphelines et des clusters encore alloués, mais le nom court n'est plus visible.

**Neutralisation des LFN orphelines avant publication** : avant d'écrire une nouvelle séquence LFN (ou une entrée courte sans LFN), le pilote examine les slots physiques immédiatement précédant le premier slot réservé à la nouvelle entrée. Tant que ces slots contigus portent l'attribut LFN `0x0F`, sans slot supprimé `0xE5` ni marqueur de fin `0x00` entre eux, ils forment une séquence LFN orpheline potentiellement réutilisable par checksum. Le pilote invalide chacun de ces slots en écrivant `0xE5` dans son premier octet, puis effectue un `flush()` réussi **avant** d'écrire les nouveaux slots LFN ou l'entrée courte. Il s'arrête au premier slot qui n'est pas une entrée LFN ; il ne modifie donc aucune séquence LFN terminée par une entrée courte existante. Si l'invalidation ou son flush échoue, la nouvelle publication est abandonnée et aucune nouvelle entrée courte n'est écrite. Pour une création avec LFN, cette neutralisation précède l'écriture de la nouvelle séquence ; pour une création 8.3, elle précède l'écriture de l'entrée courte. Les slots orphelins non adjacents au point de publication ne peuvent ainsi pas être rattachés au nouveau nom. Le cas de coupure « LFN flushé, entrée courte absente, puis nouvelle création adjacente avec checksum identique » est couvert par un test de régression qui vérifie que l'ancien nom ne réapparaît jamais.

**Barrière avant toute mutation (correction Révision 8)** : aucun ordre de ce paragraphe (création, écriture, troncature, suppression, création/suppression de répertoire, croissance) ne commence tant que le volume n'est pas **marqué sale avec succès** : les deux écritures de l'entrée 1 (`ClnShutBit = 0` dans FAT#0 puis FAT#1, §5.4/§5.5) et leurs flushes doivent avoir **réussi**. En cas d'échec de l'une des deux écritures ou de l'un des deux flushes, la session n'ouvre **pas** en écriture : l'opération de montage échoue, **aucune mutation de contenu ou de métadonnée de fichier n'a commencé ; le volume peut conserver un indicateur de fermeture incorrecte** (FAT#0 déjà marqué sale après flush — c'est un changement du secteur d'état du volume, pas une mutation de fichier, et c'est l'état attendu : le volume est correctement détecté non propre au remontage). Un volume non marqué sale n'exécute jamais une mutation (§5.5, cycle de vie étape 1, §11 cas 18).

**Création de fichier vide**
1. Si le nom utilise LFN, écrire les entrées LFN et flush.
2. Écrire l'entrée courte 8.3 avec `FileSize = 0`, `FstClus = 0` et `ATTR_ARCHIVE` (bit 5) positionné, puis flush. **Commit.** (Pour un nom 8.3 pur, seule l'étape 2 est nécessaire.)
- Aucun cluster n'est alloué et les FAT ne sont pas modifiées (correction Révision 4) : un fichier de taille nulle n'a pas de chaîne. L'allocation n'intervient qu'au premier contenu écrit (§ « Extension avec allocation » ci-dessous).
- Coupure avant 1 : aucun nom visible, aucune allocation.

**Écriture dans un fichier existant, sans nouvelle allocation**
0. Avant toute écriture de données (y compris le zéro-remplissage d'un trou), lire l'entrée courte et vérifier `ATTR_ARCHIVE`. Si le bit 5 est effacé, le positionner dans l'image complète du secteur de répertoire (read-modify-write), écrire le secteur puis effectuer un `flush()` réussi. Si l'écriture ou le flush échoue, abandonner l'opération : aucune écriture de données du fichier ne commence. Si le bit est déjà positionné sur disque, cette étape ne nécessite aucune écriture.
1. Si l'offset d'écriture dépasse l'ancienne fin de fichier, zéro-remplir d'abord les octets entre l'ancienne fin de fichier et l'offset d'écriture, flush (aucun trou non initialisé, correction Révision 4).
2. Écrire les secteurs de données concernés en place, flush.
3. Écrire l'entrée de répertoire avec `WrtTime`/`WrtDate` mis à jour, `ATTR_ARCHIVE` (bit 5) conservé à 1 et, si la taille augmente, la nouvelle `FileSize`, puis flush. La publication de la nouvelle taille est le commit logique de l'extension ; pour un écrasement de taille inchangée, les données sont déjà écrites après l'étape 2 et les horodatages sont ensuite actualisés. Si l'opération échoue après l'étape 0, le bit archive peut rester positionné même si les données n'ont pas été modifiées ; ce changement anticipé est intentionnel et ne constitue pas une fausse réussite.
- **Écrasement dans la taille existante** : l'entrée de répertoire doit tout de même être réécrite pour mettre à jour `WrtTime`/`WrtDate` (§4.5). Le contenu peut être partiellement nouveau après coupure ; si l'écriture ou le flush de l'entrée échoue après le flush des données, l'opération retourne une erreur mais les octets écrits peuvent déjà être visibles et les horodatages peuvent rester anciens. Aucun rollback ni atomicité n'est promis.
- Coupure entre 1 et 2 en extension : ancienne taille visible, octets au-delà de l'ancienne taille ignorés.

**Extension avec allocation de clusters**
1. Choisir la chaîne de nouveaux clusters libres dans FAT#0 (lecture seule), sans les marquer.
2. Écrire des zéros dans tous les secteurs des nouveaux clusters, flush. Ces clusters restent libres et ne sont pas encore visibles dans la chaîne du fichier.
3. Mettre à jour FAT#1 : nouveaux clusters marqués EOC, dernier ancien cluster lié au premier nouveau, flush, puis FAT#0, flush.
4. **Avant la première écriture de données du fichier**, relire l'entrée courte et vérifier `ATTR_ARCHIVE`. Si le bit 5 est effacé, le positionner dans l'image complète du secteur de répertoire (read-modify-write), écrire le secteur puis effectuer un `flush()` réussi. Si l'écriture ou le flush échoue, abandonner sans écrire les données du fichier ; la chaîne FAT peut alors être plus longue que `FileSize`, comme dans le cas de coupure entre 3 et 5 ci-dessous. Si le bit est déjà positionné sur disque, aucune écriture préalable n'est nécessaire. Cette barrière s'applique notamment à une extension mixte dont les données remplacent aussi des octets déjà visibles dans l'ancien dernier cluster.
5. Écrire les données dans les clusters concernés (anciens et nouveaux), flush.
6. Écrire l'entrée de répertoire (nouvelle taille, et premier cluster si le fichier était vide), avec `ATTR_ARCHIVE` conservé à 1, flush. **Commit.**
- Ordre imposé : zéro-remplissage des nouveaux clusters avant toute modification FAT, FAT avant publication ; le pré-marquage de `ATTR_ARCHIVE` est flushé avant toute écriture des données du fichier ; les données sont écrites après les FAT, avant la publication.
- Si l'offset d'écriture dépasse l'ancienne fin de fichier dans le dernier ancien cluster, la portion comprise entre l'ancienne fin de fichier et l'offset d'écriture est zéro-remplie avec les clusters (aucun trou non initialisé, correction Révision 4).
- Les nouveaux clusters ne sont jamais référencés par une entrée visible avant l'étape 6.
- Une coupure avant 3 laisse le fichier intact : les nouveaux clusters sont zéro-remplis et encore libres dans la FAT (aucune fuite de données). Entre 3 et 4, la chaîne FAT peut être plus longue que la taille visible, mais aucune donnée du fichier n'a encore été écrite ; après 4, le bit archive est déjà persistant. Entre 5 et 6, la chaîne FAT peut être plus longue que la taille visible : les données écrites dans les nouveaux clusters restent au-delà de l'ancienne taille et les octets remplacés dans l'ancien dernier cluster peuvent être visibles ; l'opération n'est pas atomique et aucun rollback n'est promis.

**Troncature (diminution)**
1. **Avant le commit**, lire et conserver en mémoire l'ancien `FstClus` et la chaîne complète à libérer (parcours borné et validé). Écrire l'entrée de répertoire avec la nouvelle taille, `WrtTime`/`WrtDate` actualisés, `ATTR_ARCHIVE` (bit 5) positionné et, si `nouvelle_taille == 0`, `FstClus = 0` dans **la même image de secteur et la même requête `write_sector`** ; flush. Le commit logique n'est confirmé qu'après le flush réussi. Cette co-écriture n'est **pas une garantie d'atomicité secteur** : si l'écriture ou le flush échoue, l'opération retourne une erreur, l'état de l'entrée est indéterminé (secteur potentiellement déchiré) et aucune libération de l'ancienne chaîne ne commence. L'ancien premier cluster et la chaîne validée restent conservés dans l'état d'opération jusqu'à la fin de la récupération de l'espace.
2. Pour `nouvelle_taille > 0`, le dernier cluster conservé (celui contenant l'octet `nouvelle_taille - 1`) est mis à EOC dans FAT#1, flush ; FAT#0, flush. **La chaîne conservée est détachée avant toute libération** (correction Révision 4).
3. Libérer les clusters au-delà de la nouvelle taille dans FAT#1, flush ; FAT#0, flush.
- Si la nouvelle taille vaut 0 : après le flush réussi de l'écriture de l'entrée contenant ensemble `FileSize = 0` et `FstClus = 0`, libérer l'ancienne chaîne complète dans FAT#1 puis FAT#0 avec flushs. Une coupure après ce commit logique peut laisser des clusters alloués mais non référencés. En cas d'échec de l'écriture/du flush de cette entrée, l'état des champs est indéterminé ; la chaîne n'est pas libérée et aucune atomicité de secteur n'est supposée.
- Coupure après le commit de l'étape 1 : nouvelle taille visible ; pour une troncature à zéro, `FstClus == 0` est déjà visible et l'ancienne chaîne peut rester allouée mais non référencée (perte d'espace). Pour une taille non nulle, l'ancienne queue peut rester attachée jusqu'à l'étape 2. Coupure entre 2 et 3 : taille réduite visible, dernier cluster conservé à EOC, queue encore marquée occupée (perte d'espace).
- La croissance par troncature suit l'ordre « extension » (§ ci-dessus) avec zéro-remplissage de la zone ajoutée.

**Suppression de fichier**
1. Écrire `0xE5` sur l'entrée courte 8.3, flush. **Commit de suppression.**
2. Si le nom possède des entrées LFN, les marquer `0xE5`, puis flush.
3. Libérer la chaîne dans FAT#1, flush ; FAT#0, flush.
- Jamais libérer avant le commit : un cluster ne peut pas être réalloué alors que le nom est encore visible.
- Coupure entre 1 et 2 : fichier invisible, clusters perdus jusqu'à réparation externe.

**Création de répertoire**
1. Choisir un cluster libre dans FAT#0 (lecture seule).
2. Écrire des zéros dans le cluster, flush ; écrire `.` et `..`, flush.
3. Attacher le cluster dans FAT#1, flush ; FAT#0, flush.
4. Si le nom utilise LFN, écrire les entrées LFN dans le parent et flush.
5. Écrire l'entrée courte 8.3 dans le parent en dernier, puis flush. **Commit.** (Pour un nom 8.3 pur, seule l'étape 5 est nécessaire.)

**Suppression de répertoire vide**
1. Marquer l'entrée courte 8.3 du parent `0xE5`, puis flush. **Commit de suppression.**
2. Si le nom possède des entrées LFN, les marquer `0xE5`, puis flush.
3. Libérer **toute la chaîne** de clusters du répertoire (parcours borné, §3) dans FAT#1, flush ; FAT#0, flush.
- Un répertoire peut croître sur plusieurs clusters (§4.4) : la libération porte sur la chaîne complète, jamais sur un seul cluster (correction Révision 4).

**Croissance de répertoire** : choisir le nombre de clusters libres nécessaire pour contenir la séquence complète de slots de la nouvelle entrée (LFN + entrée courte) et le marqueur de fin qui la suit, les zéro-remplir et flusher, puis les attacher à la chaîne dans les FAT (FAT#1, flush, puis FAT#0, flush). Si le répertoire possède déjà un marqueur de fin `0x00` mais pas assez de slots contigus avant ce marqueur pour la nouvelle séquence (LFN + entrée courte), convertir **tous les slots depuis ce marqueur jusqu'à la fin du cluster terminal existant** en slots supprimés (`0xE5`) et flusher cette neutralisation avant toute publication dans le cluster ajouté. Cette conversion est nécessaire pour que le parcours ne s'arrête pas sur un ancien `0x00` avant d'atteindre les nouveaux slots. Les nouveaux clusters étant initialisés à zéro, le premier slot suivant la nouvelle entrée courte reste le nouveau marqueur `0x00` ; la publication suit l'ordre LFN flushé puis entrée courte flushée (§5.3). Si l'invalidation/flush de l'ancien marqueur échoue, abandonner la création et ne publier aucune entrée courte. Le lien FAT est publié avant les entrées qui l'utilisent, et les clusters sont zéro-remplis avant le lien FAT.

### 5.4 Deux copies de la FAT

- **Ordre des mises à jour ordinaires des entrées FAT (chaînes) : écrire FAT#1, flush, puis FAT#0, flush** (invariant Copies FAT, §9.4). Toute publication d'entrée de répertoire ou de taille intervient après les deux flushs.
- **Ordre dédié de l'entrée 1 (`ClnShutBit`, correction Révision 7)** : les transitions de l'état du volume **dérogent** à l'ordre ordinaire, car FAT#0 est la copie de référence en lecture (§5.5) et il faut qu'après toute coupure pendant une transition, FAT#0 porte l'état le plus sûr :
  - **Marquage sale** (passage à `ClnShutBit = 0`) : écrire **FAT#0 d'abord**, flush, **puis FAT#1**, flush. Après coupure, FAT#0 est déjà sale (`0`) : le volume est détecté non propre au montage ; jamais considéré propre après une coupure pendant le marquage.
  - **Rétablissement propre** (passage à `ClnShutBit = 1`) : écrire **FAT#1 d'abord**, flush, **puis FAT#0 en dernier**, flush. FAT#0 ne devient propre qu'à la toute dernière étape : une coupure avant cette étape laisse FAT#0 sale (`0`), donc le volume reste détecté non propre ; il n'est déclaré propre qu'une fois les deux copies écrites et flusheées.
  - Cette distinction s'applique **uniquement** à l'entrée 1 ; toutes les autres entrées FAT restent sous l'ordre FAT#1 → FAT#0 ci-dessus (invariant Copies FAT).
- **Les lectures et le parcours de chaînes utilisent FAT#0 uniquement** (lecture de référence sur FAT#0, invariant Copies FAT, §9.4).
- Le pilote garantit que FAT#1 et FAT#0 sont mises à jour avec les mêmes valeurs dans le même ordre pour toute opération terminée.
- **Limite explicite** : une coupure entre les étapes 1 et 2 (écriture de FAT#1 puis FAT#0) peut laisser les copies divergentes. Le montage ne compare pas toute la FAT (coût proportionnel à la taille de la FAT sur un pilote synchrone ; non borné pour un gros volume). Une fonction de vérification complète peut être fournie aux tests et à un outil externe, mais **aucune réparation automatique n'est faite**.
- Lors d'une extension, la divergence peut toucher le lien du **dernier cluster de l'ancienne chaîne déjà référencée par l'entrée de répertoire** : après flush FAT#1 et avant flush FAT#0, FAT#1 peut pointer vers le nouveau cluster alors que FAT#0 conserve l'ancien EOC. FAT#0 reste la seule copie de référence en lecture ; la chaîne visible reste donc celle décrite par FAT#0, mais les copies ne sont pas identiques et une vérification externe peut être nécessaire. Les nouveaux clusters peuvent également être alloués dans une seule copie selon le point de coupure. Le pilote ne prétend pas que toute divergence concerne uniquement des clusters non référencés, et ne répare jamais automatiquement cette divergence. Un volume SYSTEMES n'est pas garanti « chkdsk-clean » après coupure.
- `ExtFlags` avec miroir désactivé : volume rejeté (§2.1).

### 5.5 Indicateurs volume propre / arrêt incorrect (`ClnShutBit`, `HrdErrBit`)

- Convention FAT32 (table approuvée en revue, polarité confirmée par la référence Microsoft) : dans l'entrée 1 de la FAT, bit 27 = `ClnShutBit` (1 = arrêt propre, 0 = volume non propre) ; bit 26 = `HrdErrBit` (1 = aucune erreur matérielle signalée, 0 = erreur matérielle signalée).
- **Traitement séparé des deux indicateurs (correction Révision 3)** : `ClnShutBit` et `HrdErrBit` ne sont **pas fusionnés** dans une définition ambiguë de « propre ». L'état d'arrêt (propre/non propre) est décidé **uniquement par `ClnShutBit`**. L'indicateur d'erreur matérielle `HrdErrBit` est un état distinct : `1` = aucune erreur lue/écrite rencontrée, `0` = une erreur matérielle a été signalée.
- **Politique explicite de `HrdErrBit` (corrigée en Révision 8)** : `HrdErrBit` est **lu et préservé uniquement** — le pilote ne le modifie jamais, ni au montage, ni après une erreur disque en cours de session, ni à la fermeture. **Politique de montage : `HrdErrBit == 0` (`hard_error == true`) impose la lecture seule par défaut, comme le volume non propre** — le pilote ne réouvre pas l'écriture sur un volume ayant signalé une erreur d'E/S antérieure sans une décision explicite de l'exploitant. **Réautorisation des écritures : uniquement par l'option explicite et dédiée `allow_hard_error`**, distincte de `allow_unclean` (les deux sont cumulables et chacune ne lève que sa propre barrière). Cette option : (1) n'efface pas `HrdErrBit` (le bit reste à 0, exposé comme `hard_error`), (2) ne répare aucune métadonnée, (3) ne désactive pas l'invariant Erreurs disque — toute erreur active échoue toujours l'opération (jamais un succès, §5.8). **Risque explicite (précision Révision 8)** : `allow_hard_error` est une **dérogation de politique assumée par l'exploitant, avec risque de perte ou de corruption de données** — elle n'apporte aucune garantie de récupération et ne rend pas le support fiable ; elle permet seulement de poursuivre un travail de récupération ou de sauvegarde sur un volume dont une erreur matérielle antérieure a été signalée. **Cohérence non compromise** : une écriture autorisée par `allow_hard_error` s'exécute sous les mêmes invariants (ordre §5.3, Copies FAT §5.4, Publication, Concurrence) qu'une écriture ordinaire ; l'option transfère à l'exploitant une incertitude résiduelle sur l'état physique historique du support, sans créer d'état intermédiaire que ces invariants laisseraient passer et sans promettre de réparation. **`hard_error` reste exposé dans l'état VFS même après une session d'écriture réussie** (le bit n'est jamais effacé par le pilote, §5.5 état exposé) : un volume ayant eu `HrdErrBit == 0` reste signalé comme `hard_error` au montage suivant, tant que l'outil externe (`fsck.vfat`/`chkdsk`) ne l'a pas remis à 1. La remise à 1 de `HrdErrBit` relève de cet outil externe, hors périmètre du pilote.
- `ClnShutBit` est le **seul** indicateur mis à jour par le pilote : marqué à 0 avant la première mutation d'une session lecture/écriture, remis à 1 à la fermeture propre. Toute mise à jour de `ClnShutBit` suit l'**ordre dédié de l'entrée 1** (correction Révision 7, §5.4) — marquage sale : FAT#0 d'abord, flush, puis FAT#1, flush ; rétablissement propre : FAT#1 d'abord, flush, puis FAT#0 en dernier, flush — qui déroge à l'ordre ordinaire FAT#1 → FAT#0 des entrées de chaînes, afin que la copie de référence (FAT#0) porte toujours l'état le plus sûr après une coupure.
- **Volume non propre** = `ClnShutBit == 0` dans FAT#0. Un volume non propre reste lisible en lecture seule.
- Montage en lecture/écriture sur volume propre : avant la première mutation de la session, le pilote écrit l'entrée 1 avec `ClnShutBit = 0` dans **FAT#0 d'abord, flush, puis FAT#1**, flush (§5.4, ordre dédié entrée 1). Il conserve `HrdErrBit` tel quel.
- Fermeture propre du volume : `ClnShutBit` est remis à 1 dans **FAT#1 d'abord, flush, puis FAT#0 en dernier**, flush. Si une étape échoue, la fermeture n'est pas annoncée comme propre.
- Montage sur volume non propre : **lecture seule par défaut**. Le montage inscriptible exige l'option explicite `allow_unclean`. Cette option permet d'écrire sans réparation : elle **ne rend pas le volume propre** et ne répare aucune métadonnée. À la fermeture propre, `ClnShutBit` est remis à 1 dans les deux copies ; `HrdErrBit` est préservé.
- **Comportement au montage** : volume propre et `HrdErrBit == 1` → montage lecture/écriture ; volume non propre → montage lecture seule par défaut ; `HrdErrBit == 0` (`hard_error`) → montage lecture seule par défaut ; écriture sur volume non propre uniquement avec l'option explicite `allow_unclean` ; écriture avec `hard_error == true` uniquement avec l'option explicite et dédiée `allow_hard_error` (`allow_unclean` ne lève pas la barrière `hard_error`, et réciproquement) ; aucun balayage ni réparation automatique au montage ; un volume non propre ou avec `hard_error` reste toujours lisible en lecture seule (décision §9.1).
- **État exposé au VFS** : le résultat de `mount_fat32` porte `unclean: bool` (volume non propre), `hard_error: bool` (`HrdErrBit == 0`), `allow_unclean: bool`, `allow_hard_error: bool`, `writable: bool` et la raison de lecture seule. Le VFS expose cet état (par exemple `fat32_mount_state()`). Toute mutation est refusée avec `ReadOnlyVolume` (errno `EROFS`, voir §7.3) tant que la barrière correspondante n'est pas levée : volume non propre sans `allow_unclean`, ou `hard_error == true` sans `allow_hard_error`. Aucune réparation automatique n'est effectuée, ni au montage, ni avant/après une mutation.
- Une coupure QEMU (arrêt brutal, `isa-debug-exit`) laisse le volume non propre et lisible ; l'écriture suivante exige `allow_unclean` ou un `chkdsk`/`fsck.vfat` externe. C'est le comportement attendu, pas un échec.
- Autoriser l'écriture sur un volume non propre ne signifie pas que le volume est réparé : l'état « non propre » n'est effacé qu'à la fermeture propre du volume (fin de vie du montage), où `ClnShutBit` est remis à 1 dans les deux copies FAT. L'état du volume (non propre, non réparé) est exposé au VFS dès le montage (le backend ne le masque pas).

**Cycle de vie de `ClnShutBit` (bit 27)**

1. **Marquage sale avant toute mutation** : l'ouverture d'une session de montage inscriptible marque le volume sale (`ClnShutBit = 0`) **dans FAT#0 d'abord, flush, puis FAT#1**, flush, **avant** la première mutation. Aucune mutation ne s'exécute sur un volume non marqué sale. **En cas d'échec de l'une des deux écritures ou de l'un des deux flushes, la session n'ouvre pas en écriture : l'opération est abandonnée, l'erreur remontée ; aucune mutation de contenu ou de métadonnée de fichier n'a commencé, mais le volume peut conserver un indicateur de fermeture incorrecte** (FAT#0 déjà marqué sale après flush : changement du secteur d'état du volume, pas une mutation de fichier — le volume est correctement détecté non propre, cf. matrice de coupure ci-dessous, correction Révision 8, §5.3). L'ordre dédié (correction Révision 7, §5.4) garantit que la copie de référence FAT#0 est la première à devenir sale et la dernière à redevenir propre.
2. **Session** : toutes les mutations s'exécutent sous les invariants Concurrence et Erreurs disque (§9.4), selon les ordres §5.3.
3. **Rétablissement du statut propre** : le statut propre (`ClnShutBit = 1`) n'est rétabli qu'à la fermeture du volume, **après la synchronisation réussie (flush) de toutes les données et métadonnées en attente**, puis écrit **dans FAT#1 d'abord, flush, puis FAT#0 en dernier**, flush. FAT#0 ne porte la valeur propre qu'une fois toutes les données synchronisées et la seconde copie déjà propre.
4. **Les erreurs ne déclarent jamais propre** : toute erreur de lecture, d'écriture ou de flush à n'importe quelle étape (mutation, synchronisation, fermeture) interdit de déclarer le volume propre — la fermeture n'est annoncée comme propre que si toutes les étapes ont réussi ; sinon le volume reste marqué sale et la fermeture est signalée comme non propre.
5. **Ordre des copies FAT — distinction (correction Révision 7)** : les mises à jour de l'entrée 1 (marquage sale et rétablissement propre) **ne suivent pas** l'ordre ordinaire FAT#1 puis FAT#0 des entrées ordinaires : marquage sale = FAT#0 → FAT#1 ; rétablissement propre = FAT#1 → FAT#0. La règle de sûreté : **FAT#0 porte la valeur propre en dernier, jamais en premier** (§5.4).

**Matrice de coupure des transitions de `ClnShutBit` (correction Révision 9)** — les états ne sont affirmés qu'aux frontières de flush réussi. Une écriture émise mais pas encore suivie de son flush a un résultat de persistance indéterminé ; FAT#0 reste la copie de référence en lecture.

| Transition | Frontière observée | FAT#0 | FAT#1 | Volume détecté au montage |
|---|---|---|---|---|
| Marquage sale | État initial, avant toute écriture | `1` | `1` | propre |
| | Écriture FAT#0 émise, flush pas encore réussi | indéterminé (`0` ou `1`) | `1` | indéterminé |
| | Flush FAT#0 réussi | `0` | `1` | **non propre** |
| | Écriture FAT#1 émise, flush pas encore réussi | `0` | indéterminé (`0` ou `1`) | **non propre** (FAT#0 déjà sale) |
| | Flush FAT#1 réussi | `0` | `0` | non propre |
| Rétablissement propre | État initial, avant toute écriture | `0` | `0` | non propre |
| | Écriture FAT#1 émise, flush pas encore réussi | `0` | indéterminé (`0` ou `1`) | **non propre** (FAT#0 reste sale) |
| | Flush FAT#1 réussi | `0` | `1` | non propre |
| | Écriture FAT#0 émise, flush final pas encore réussi | indéterminé (`0` ou `1`) | `1` | indéterminé |
| | Flush FAT#0 final réussi | `1` | `1` | propre |

Un échec de `write_sector` ou de `flush()` avant la frontière indiquée laisse l'état de persistance indéterminé pour le secteur concerné ; il ne doit jamais être décrit comme une valeur garantie. Après le flush FAT#0 réussi du marquage sale, FAT#0 porte durablement l'état non propre avant toute mutation. Pendant le rétablissement propre, FAT#0 reste sale jusqu'à l'émission de sa dernière écriture ; à partir de cette écriture et jusqu'au flush final réussi, l'état remonté est indéterminé. La fermeture n'est déclarée propre qu'après ce dernier flush réussi. Ces garanties restent conditionnées au respect du contrat `flush()` par le périphérique ; elles ne constituent pas une preuve d'atomicité physique d'un secteur, qui demeure traitée séparément au §5.2. (contre-revue Révision 9)

### 5.6 FSInfo

- **Emplacements exacts** : FSInfo primaire = LBA `start + BPB_FSInfo`. Une copie physique du FSInfo se trouve dans la séquence de secours à LBA `start + BkBootSec + 1`, mais **elle n'est pas tenue à jour**. Le champ `BPB_FSInfo` de la copie du secteur de boot de secours conserve la même valeur que celui du secteur primaire : les deux BPB désignent donc le FSInfo primaire (`start + BPB_FSInfo`), pas la copie physique de secours. Le pilote ne lit ni ne met à jour cette copie (§2.1).
- Signatures vérifiées sur le FSInfo **primaire** : `LeadSig = 0x41615252` (offset 0), `StrucSig = 0x61417272` (484), `TrailSig = 0xAA550000` (508). **FSInfo primaire invalide (signatures absentes ou erronées) : ignoré et jamais écrit**. La copie physique de secours n'est ni lue ni utilisée pour restaurer le primaire ; elle reste intacte. C'est le comportement « jamais fatal » du montage.
- `Free_Count` et `Nxt_Free` sont **advisory**. Le pilote ne s'en sert jamais pour décider qu'un cluster est libre ; seules les entrées FAT font foi.
- **Invalidation pré-commit uniquement** : pour toute opération qui alloue ou libère des clusters, et uniquement si le FSInfo primaire a été validé au montage (signatures et LBA primaire contrôlés), écrire `Free_Count = 0xFFFFFFFF` et `Nxt_Free = 0xFFFFFFFF` dans le seul secteur `start + BPB_FSInfo`, puis réussir son flush **avant toute mutation FAT et avant le commit de namespace**. Si cette écriture ou ce flush échoue, l'opération est abandonnée avant toute mutation FAT ou publication d'entrée ; les clusters éventuellement déjà zéro-remplis restent libres et non référencés. Après le commit, aucune écriture FSInfo supplémentaire n'est effectuée : les champs restent « inconnus » et ne sont jamais utilisés comme source de vérité. Cette règle évite qu'un échec FSInfo post-commit transforme une suppression/troncature déjà visible en erreur ambiguë. **La copie physique à `start + BkBootSec + 1` n'est jamais écrite**. Un FSInfo primaire invalide reste ignoré et jamais touché.
- Le pilote peut utiliser `Nxt_Free` comme simple point de départ de recherche dans FAT#0 s'il est plausible (`2 <= Nxt_Free < cluster_count + 2`), sans jamais s'y fier pour la validation.
- Les clusters nouvellement alloués sont zéro-remplis avant toute publication (pas de fuite de données d'un ancien fichier).

### 5.7 Table des états après coupure (par opération)

| Opération | Coupure avant commit | Coupure après commit |
|---|---|---|
| Création (fichier vide) | Aucun nom visible, aucune allocation (aucun cluster engagé) | Nom visible, `FstClus == 0`, `FileSize == 0` |
| Écrasement en place | Ancienne taille ; contenu partiellement neuf possible | Données déjà écrites ; horodatage actualisé si son écriture/flush réussit ; un échec tardif peut laisser les données modifiées et les horodatages anciens |
| Extension | Ancienne taille ; clusters orphelins rattachés possibles | Nouvelle taille ; données écrites avant commit |
| Troncature | Ancienne taille ; chaîne intacte | Nouvelle taille ; selon la phase : chaîne encore rattachée (avant le détachement EOC) ou détachée et queue encore marquée occupée (après) — jamais de cross-link (§5.3) |
| Suppression | Fichier visible et lisible | Nom masqué ; clusters à libérer encore occupés possibles |
| Création de répertoire | Aucun nom ; cluster orphelin possible | Répertoire vide visible |
| Suppression de répertoire | Répertoire visible | Nom masqué ; chaîne complète du répertoire encore occupée possible |
| Croissance de répertoire | Ancien contenu intact ; cluster orphelin possible | Nouvelles entrées visibles |

Aucune de ces coupures ne doit rendre un fichier existant non lisible avec des données d'une autre opération : les clusters ne sont réutilisés qu'après libération confirmée et sont zéro-remplis avant toute réutilisation.

**Frontière du commit** : un échec de `write_sector` sur l'entrée courte, ou du `flush()` qui la suit, retourne une erreur mais ne prouve pas que la publication n'a pas atteint le support. **Si et seulement si** la *power-fail atomicity* du secteur concerné est établie pour le backend et le support réels (§5.2), le secteur contenant le marqueur de commit est ancien ou nouveau, sous réserve que les données et métadonnées préalables aient été durablement flusheées et que le marqueur soit publié en dernier. Cette condition ne donne aucune atomicité à un groupe de secteurs. **Sans preuve de cette garantie physique**, le secteur peut être partiellement écrit et la SPEC ne garantit ni ancien ni nouvel état, ni l'absence de corruption intermédiaire. Le test doit dans tous les cas vérifier que l'erreur n'est jamais présentée comme un succès.

Aucun test ne doit imposer l'ancien ou le nouvel état lorsque la garantie physique requise n'est pas établie ; seule l'erreur remontée est impérative.

Note : les clusters orphelins du tableau ci-dessus proviennent d'allocations zéro-remplies avant toute marque FAT (§5.2/§5.3) : une coupure ne peut donc jamais exposer l'ancien contenu d'un cluster libéré — seule de l'espace peut être perdue (et, dans le cas de l'extension après écriture des données, des données du fichier lui-même restées invisibles faute de taille publiée).

### 5.8 Invariants verrouillés (conditions validées)

| Invariant | Exigence | Mise en œuvre prévue |
|---|---|---|
| Chaînes FAT | Nombre maximal de clusters parcourus borné par `cluster_count`, détection des boucles et des références invalides (`< 2`, `>= cluster_count + 2`, mauvais cluster, libre dans une chaîne) | Compteur de visites + marquage ou borne ; `CorruptChain` remonté, jamais de boucle infinie |
| Copies FAT | FAT#1 écrite avant FAT#0 pour les entrées ordinaires ; **ordre dédié pour l'entrée 1 (`ClnShutBit`) : FAT#0 d'abord au marquage sale, FAT#0 en dernier au rétablissement propre** ; lecteur de référence sur FAT#0 uniquement | Ordre §5.4 appliqué à chaque écriture FAT, avec la distinction entrée 1 (correction Révision 7) ; matrice de coupure §5.5 |
| Publication | Une entrée de répertoire ne référence jamais une chaîne non initialisée ni des données non flusheées | Ordre §5.3 : zéro-remplissage → FAT#1/#0 flusheées → données → entrée de répertoire |
| Concurrence | Sérialisation des mutations d'un même volume ; un seul écrivain à la fois | Verrou `ROOT` puis verrou `ROOT_DISK` dans cet ordre ; aucune mutation FAT32 hors de ce verrou ; mutations refusées si le volume est sale sans `allow_unclean` |
| Erreurs disque | Une erreur de lecture, d'écriture ou de flush n'est jamais présentée comme un succès | Arrêt immédiat, aucune publication supplémentaire, erreur remontée (§5.2) |

**Cohérence ≠ atomicité** : ces invariants garantissent l'ordre des publications et empêchent de réutiliser un cluster avant sa libération confirmée ; ils ne garantissent pas une atomicité multi-secteurs. Une coupure peut laisser des métadonnées partiellement modifiées (clusters orphelins, copies FAT divergentes sur clusters non publiés, volume sale). Aucun mécanisme ne prétend annuler une opération interrompue. La garantie « secteur ancien ou nouveau » sur une coupure n'existe que si la *power-fail atomicity* du backend et du support est établie indépendamment (§5.2) ; le contrat logiciel `SectorDevice` et les tests simulés ne suffisent pas. Sans cette preuve, un secteur peut être déchiré ; seule l'erreur remontée par l'API est contractuelle.

Ces mêmes invariants, avec leurs références, sont réaffirmés et opposables au §9.4.

---

## 6. Noms de fichiers et conversion

- Les noms VFS sont des chaînes UTF-8, sans `/`, sans NUL, sans `.` ni `..`, sans composant vide.
- Convertir en UTF-16 ; longueur ≤ 255 unités. Refuser les espaces initiaux ou finaux et les caractères interdits FAT32 (`" * / : < > ? \ |`), les codes de contrôle, les points finaux et les noms réservés FAT (`CON`, `PRN`, `AUX`, `NUL`, `COM1..9`, `LPT1..9`, avec ou sans extension).
- Un nom qui ne tient pas dans la limite VFS actuelle renvoie `NameTooLong` / `ENAMETOOLONG`. WP2.2-C/D décide si la limite VFS par composant (actuellement 46 octets pour SYSFS2) est relevée pour FAT32 sans toucher aux règles SYSFS2. Proposition : conserver la limite par composant du VFS pour SYSFS2, ajouter une limite par backend de 255 octets pour FAT32 et vérifier que le tampon de chemin syscall de 255 octets reste cohérent (un chemin complet plus long que 255 octets est déjà refusé par l'ABI).
- La comparaison de noms et la résolution de composants suivent le *simple case folding* Unicode 15.1 (table C/S, sans normalisation canonique) pour les LFN et les alias 8.3. Pour les noms courts sans LFN, décoder d'abord le nom OEM selon CP437 (avec le traitement du premier octet `0x05` défini au §4.3), puis appliquer cette même table Unicode aux caractères décodés ; une comparaison ASCII seule est insuffisante. Cette règle est identique à §4.3 pour la recherche, les collisions et les doublons, tout en préservant la graphie originale renvoyée par `read_dir`. Aucun repli silencieux vers un autre nom.
- `.` et `..` ne sont jamais renvoyés par `SYS_READDIR`, et leur création/suppression explicite via l'API est refusée comme pour SYSFS2.

---

## 7. Intégration VFS et syscalls

### 7.1 Backend VFS

- Ajouter un champ FAT32 au VFS (et non un trait général) pour ne pas toucher la logique SYSFS1/SYSFS2. Toutes les méthodes existantes gagnent une branche FAT32 équivalente ; les branches SYSFS restent inchangées.
- Mount : `mount_fat32(volume)` valide le BPB, la FAT[0]/FAT[1] (entrées 0 et 1), la racine (cluster et chaîne lisible) avant de publier le montage. Un volume invalide ne remplace pas un montage existant.
- Concurrence et sérialisation : les opérations FAT32 s'exécutent sous le verrou `ROOT`, et le verrou disque (`ROOT_DISK`) est pris à l'intérieur, dans le même ordre que SYSFS2. Plusieurs mutations d'un même volume ne s'entrelacent jamais : un seul écrivain à la fois, pour toute la durée d'une opération (§5.8). Les lectures concurrentes sont également sérialisées par ces verrous (pas de cache partagé).
- Le périphérique reste possédé par `rootfs` ; le VFS reçoit `&mut D` et `start_lba` comme pour SYSFS2. Pas de cache disque partagé en WP2.2 ; chaque opération lit les secteurs nécessaires.
- Identité d'un fichier ouvert : **identité typée (correction Révision 3, variantes harmonisées Révision 5)** — `OpenFile` stocke `FileId` au lieu de `inode_index: u32`, avec deux variantes : `FileId::Inode(inode_index)` pour SYSFS1/SYSFS2 (branches et tampons inchangés) et `FileId::Fat(FatFileRef)` pour FAT32, où `FatFileRef` reste le descripteur — LBA de l'entrée de répertoire, index du slot, premier cluster, taille — relu à chaque opération. La variante `Inode(u32)` préserve exactement la sémantique actuelle de `inode_index` pour SYSFS1/SYSFS2 (aucun changement de comportement ni des branches existantes : la structure de l'enum épouse l'ancien champ, les branches SYSFS lisent `FileId::Inode`). Variante alternative acceptée : une table de handles dédiée FAT32 adossée à `OpenFile` sans toucher au champ SYSFS. L'une ou l'autre doit être retenue pour WP2.2-D ; en aucun cas `inode_index` n'est réutilisé avec une autre signification. Suppression refusée tant qu'un handle le référence.
- **Stabilité de `FatFileRef` (clarification Révision 6)** : le descripteur reste stable tant que le handle est ouvert — le pilote ne déplace ni ne compacte jamais les entrées de répertoire (croissance de répertoire par ajout en fin de chaîne de clusters, §4.4 ; suppression par marquage `0xE5` sans réorganisation, §4.4), et la suppression d'une entrée référencée par un handle ouvert est refusée (`Busy`, §4.4) : un slot supprimé ne peut donc pas être réutilisé par une nouvelle entrée pendant qu'un handle le référence. La taille et le premier cluster sont relus à chaque opération : une troncature à zéro (retour à `FstClus == 0`, §5.3) ou un changement de taille sont visibles par le handle sans invalider le descripteur. La réutilisation différée d'un slot (`0xE5` puis création) n'est possible qu'après fermeture du dernier handle le référençant.
- Offsets : `read`/`write_persistent` utilisent l'offset courant en octets ; `read_dir` utilise un offset d'entrée de répertoire en slots physiques, en sautant les entrées LFN consommées et les slots supprimés.

### 7.2 Correspondance des opérations

| VFS | FAT32 |
|---|---|
| `open(path)` | résolution composant par composant ; racine = `RootClus` |
| `read(handle, buf)` | lecture à l'offset, traverse la chaîne, retourne `Ok(0)` à EOF |
| `read_dir(handle, buf)` | parcourt les slots, assemble LFN + 8.3, filtre `.`/`..`, renvoie noms UTF-8 séparés par `\n` |
| `create_file_persistent` | §5.3 création |
| `write_persistent` | §5.3 écriture/extension |
| `truncate_file_persistent` | §5.3 troncature |
| `create_dir_persistent` | §5.3 création de répertoire |
| `remove_file_persistent` | §5.3 suppression |
| `remove_empty_dir_persistent` | §5.3 suppression de répertoire vide |
| `close(handle)` | libère le handle ; pas d'écriture |
| Pas d'opération | `rename`, `seek`, `fsync` utilisateur |

### 7.3 Erreurs

Mapping vers `VfsError` existant : `NotFound`, `AlreadyExists`, `NotADirectory`, `IsDirectory`, `DirectoryNotEmpty`, `Busy`, `NameTooLong`, `InvalidPath`, `BufferTooSmall`, `IoError`.

**Compatibilité ABI vérifiée**

- Constat : le kernel définit 15 constantes errno (valeurs standard : -2 `ENOENT`, -5 `EIO`, -9 `EBADF`, -14 `EFAULT`, -16 `EBUSY`, -17 `EEXIST`, -19 `ENODEV`, -20 `ENOTDIR`, -21 `EISDIR`, -22 `EINVAL`, -24 `EMFILE`, -36 `ENAMETOOLONG`, -38 `ENOSYS`, -39 `ENOTEMPTY`, -75 `EOVERFLOW`). La table errno de `docs/SYSCALL_ABI.md` en documente 14 et omet `ENOENT` (-2), écart de documentation préexistant.
- `EROFS` (-30) et `ENOSPC` (-28) n'existent pas aujourd'hui ; aujourd'hui les erreurs de volume plein / volume non inscriptible remontent en `IoError`/`EIO`.
- Décision : l'ajout de `NoSpace` → `ENOSPC` (-28), `ReadOnlyVolume` → `EROFS` (-30) et `AccessDenied` → `EACCES` (-13, refus d'écriture/troncature sur une entrée `ATTR_READ_ONLY`, §4.1) est une **extension ABI documentée** : nouvelles constantes `ERROR_NO_SPACE`, `ERROR_READ_ONLY` et `ERROR_ACCESS_DENIED` dans `kernel/src/syscall.rs`, **aucune valeur existante n'est modifiée**, aucun numéro de syscall (0-13) ne change, lignes ajoutées à la table errno de `SYSCALL_ABI.md` (en profitant pour y ajouter la ligne `ENOENT` manquante), et couverture dans le test unitaire de mapping `maps_vfs_errors_to_stable_errno_values` (kernel/src/syscall.rs). En attendant WP2.2-D, les erreurs correspondantes continuent d'être remontées en `IoError`/`EIO`.
- L'état `unclean`/`writable` du volume est exposé au VFS (§5.5). Aucun numéro de syscall nouveau n'est introduit par WP2.2.

### 7.4 Rootfs et détection

- Après les tests de magic `SYSFS2` et `SYSFS1`, `rootfs::mount` tente la validation BPB FAT32 si le secteur 0 porte la signature `0x55AA`. Un échec de validation garde le comportement non fatal actuel.
- Les helpers `*_sysfs2_*` restent intacts. WP2.2-D ajoute des helpers neutres qui aiguillent vers SYSFS2 ou FAT32 selon le backend monté, sans changer les noms de syscalls ni les codes d'erreur.

---

## 8. Découpage WP2.2-B à WP2.2-F

Chaque sous-étape est indépendante, sur la branche `feat/wp2-2-fat32`, avec son propre commit et ses tests. Aucune fusion sur `main` avant CI verte.

| Étape | Contenu | Vérifiable par |
|---|---|---|
| WP2.2-B | Lecture seule : BPB, validation de géométrie/secteur de secours, FAT#0, parcours de chaînes borné, entrées 8.3 et LFN, `read_dir`, `read`, montage FAT32 dans un module isolé | Tests hôtes sur images FAT32 générées ; aucune écriture disque |
| WP2.2-C | Écriture : `ClnShutBit`, ordre §5.3, allocation/libération, zéro-remplissage, alias 8.3, création/écriture/troncature/suppression/répertoire, FSInfo « inconnu » | Tests hôtes avec `MemoryDisk` + modèle de coupure à chaque frontière de flush ; comparaison de l'image avec `fsck.vfat`/`mtools` hors CI si disponible |
| WP2.2-D | VFS : champ backend FAT32, identité `FileId` (`Inode`/`Fat`), mapping d'erreurs, montage dans `rootfs` par détection BPB, helpers neutres, syscalls `OPEN/READ/WRITE/CLOSE/READDIR/CREATE/MKDIR/UNLINK/RMDIR/TRUNCATE` | Tests VFS hôtes + tests de non-régression SYSFS2 inchangés |
| WP2.2-E | Persistance QEMU : script deux boots avec image FAT32 créée par `mkfs.vfat -F 32`, boot 1 écrit `persist.txt`, arrêt brutal, boot 2 relit le contenu | Script QEMU + marqueurs de log, contenu comparé au sha256 attendu ; contre-vérification hôte indépendante avec `mtype` (mtools) sur la même image |
| WP2.2-F | Audit final, matrice crash FAT32, tests de régression complets, CI 16 jobs | CI entière verte sur le SHA exact du PR |

### Critères de sortie de chaque étape

- B : aucun volume invalide n'est monté ; aucune boucle de chaîne ne bloque ; les volumes FAT12/16 sont rejetés ; **frontières de la borne §2.1 (correction Révision 5)** : `last_cluster == 0x0FFFFFEF` monté et lu OK (volume maximal valide) ; `last_cluster == 0x0FFFFFF0` rejeté (`InvalidBootSector`) ; débordement de `cluster_count + 1` rejeté (`InvalidBootSector`) ; volume avec `cluster_count + 1` dans `0x0FFFFFF0..0x0FFFFFF6` bloqué au montage, pas seulement au parcours (couverture des limites exactes de la plage réservée).
- C : chaque opération respecte l'ordre §5.3, vérifiable par journal d'écritures du disque de test ; aucune écriture hors bornes ; aucune allocation de cluster déjà référencé ; **barrière avant mutation (correction Révision 8)** : aucune mutation de fichier avant le succès des deux écritures + flushes du marquage sale (`ClnShutBit`, cas 18) ; **modèle de panne (cas 17)** : les tests injectent explicitement des erreurs et peuvent simuler une écriture déchirée, mais ne prétendent pas prouver l'atomicité physique du support ; aucune promesse ancien/nouveau secteur sans preuve matérielle indépendante (§5.2) ; politique `hard_error == true` : lecture seule par défaut, mutations seulement avec `allow_hard_error` (cas 1).
- D : SYSFS2/SYSFS1 inchangés et leurs tests verts ; scénario `create/write/read/close` FAT32 passe depuis le VFS.
- E : contenu de `persist.txt` identique avant/après reboot QEMU ; second boot ne nécessite aucune réparation.
- F : 16/16 jobs verts et aucun test ignoré.

---

## 9. Décisions validées avant WP2.2-B

### 9.1 Décision 1 — Volume marqué sale : montage en lecture seule (validée)

Comportement : volume propre et `HrdErrBit == 1` → montage lecture/écriture ; volume non propre → montage lecture seule par défaut ; `hard_error == true` (`HrdErrBit == 0`) → montage lecture seule par défaut ; écriture sur volume non propre uniquement avec l'option explicite `allow_unclean` ; écriture avec `hard_error == true` uniquement avec l'option explicite et dédiée `allow_hard_error` (les deux options sont cumulables et ne lèvent chacune que leur propre barrière) ; aucun balayage ou réparation automatique au montage. Écrire sur un volume non propre ou avec `hard_error == true` ne répare rien : l'état (non propre, non réparé) est exposé au VFS. Le pilote lit les deux indicateurs de l'entrée 1, mais n'exploite que `ClnShutBit` (bit 27) pour la propreté du volume et ne met à jour que lui ; `HrdErrBit` (bit 26) est lu et préservé sans jamais être modifié (ni au montage, ni après une erreur disque, ni à la fermeture), et est exposé comme état séparé `hard_error` (correction Révision 3, §5.5). **Politique `HrdErrBit` corrigée (correction Révision 8)** : contrairement à la justification de la Révision 7 (qui laissait `allow_unclean` seul décider), `hard_error == true` **impose la lecture seule par défaut et l'écriture n'est réautorisée que par l'option dédiée et explicite `allow_hard_error`** — jamais par `allow_unclean` seul. Justification : `HrdErrBit == 0` signale une erreur d'E/S antérieure ; la prise en charge des erreurs actives par l'invariant Erreurs disque (toute erreur échoue l'opération, §5.8) ne suffit pas à établir que le support est sûr à l'écriture — autoriser les écritures sur un volume ayant signalé une erreur matérielle sans décision d'exploitant exposerait le volume à une écriture alors qu'un défaut physique a déjà été signalé. La cohérence n'est pas compromise par `allow_hard_error` car l'option : (1) laisse `HrdErrBit == 0` intact et exposé (`hard_error`), ne prétendant ni réparer ni masquer ; (2) n'altère aucun invariant — toute écriture autorisée reste soumise aux ordres §5.3, aux invariants §9.4 et à l'invariant Erreurs disque ; (3) est une décision explicite de l'exploitant, qui assume le risque matériel résiduel, pas une levée silencieuse de garde. (Référence : §5.5.) Le cycle de vie complet du bit 27 (marquage sale avant mutation, rétablissement propre après synchronisation, erreurs ne déclarant jamais propre, **ordre dédié des copies FAT — FAT#0 d'abord au marquage sale, en dernier au rétablissement propre — et matrice de coupure, corrections Révisions 7 et 8**) est décrit au §5.4/§5.5.

### 9.2 Décision 2 — Zéro-remplissage des clusters alloués (validée, exigence de sécurité)

Ordre obligatoire : 1. choisir les clusters libres ; 2. écrire des zéros dans tous leurs secteurs ; 3. effectuer le flush requis ; 4. mettre à jour les entrées FAT (toujours FAT#1 puis FAT#0, §5.4) ; 5. publier l'entrée de répertoire ; 6. confirmer le succès de l'opération. Un fichier nouvellement créé ne doit jamais pouvoir lire les anciennes données présentes sur les clusters précédemment libérés. (Références : §5.3, §5.6.)

### 9.3 Décision 3 — Validation structurelle du BPB (validée sous conditions)

Accepter les volumes créés avec `mkfs.vfat -F 32` même avec `cluster_count < 65525`, avec validation structurelle stricte : `RootEntCnt == 0`, `FATSz16 == 0`, `FATSz32` non nul, `FSVer` pris en charge, `RootClus` dans les limites du volume, capacité de la FAT suffisante pour représenter tous les clusters, cohérence des secteurs réservés, des copies FAT et des limites du volume, rejet des débordements arithmétiques et des plages disque invalides. L'acceptation d'un petit volume FAT32 ne doit jamais conduire à accepter une structure FAT12/FAT16 mal interprétée comme FAT32. (Référence : §2.1.)

### 9.4 Invariants verrouillés (opposables à WP2.2-B)

| Invariant | Exigence | Référence |
|---|---|---|
| Chaînes FAT | Nombre maximal de clusters parcourus, détection des boucles et références invalides | §3 |
| Copies FAT | FAT#1 écrite avant FAT#0 pour les entrées ordinaires ; ordre dédié pour l'entrée 1 (`ClnShutBit`, §5.4) ; lecture de référence sur FAT#0 | §5.4, §5.5 (matrice de coupure, Révision 7) |
| Publication | Une entrée de répertoire ne référence jamais une chaîne non initialisée | §5 (point de commit, §5.1) |
| Concurrence | Sérialisation des mutations d'un même volume | §7.1 (verrous ROOT puis ROOT_DISK) |
| Erreurs disque | Une erreur de lecture, d'écriture ou de flush n'est jamais présentée comme une opération réussie | §1, §5.2 |

Ces invariants sont opposables : tout code de WP2.2-B/C doit les respecter, et ils doivent être couverts par des tests.

### 9.5 Garanties de cohérence vs garanties d'atomicité

Les garanties de cohérence (ordre d'écriture, barrières de flush, invariants §9.4) doivent être distinguées des garanties d'atomicité : FAT32 n'est pas transactionnel. Une coupure pendant une mutation peut laisser des métadonnées partiellement modifiées (états tabulés §5.7). Le pilote, ses commentaires et ses tests ne doivent jamais promettre l'atomicité multi-secteurs. Une garantie « secteur ancien ou nouveau » après coupure exige une preuve indépendante de *power-fail atomicity* pour le backend et le support réels (§5.2) ; elle ne découle ni du contrat logiciel `SectorDevice` ni des tests simulés. Sans cette preuve, un secteur peut être partiellement écrit.

### 9.6 Statut

Les décisions §9.1 à §9.3 sont validées en revue (2026-12-26). L'implémentation de WP2.2-B (périmètre lecture seule défini au §8) n'est autorisée qu'après la revue complète de ce document et de `docs/WP2_2A_FAT32_AUDIT_INTERFACES.md`. Aucun code de pilote n'est écrit avant la fin de la revue complète.

### Périmètre de WP2.2-B (autorisé après la revue complète, §9.6)

- **Dans le périmètre** : lecture et validation du secteur de boot, parsing du BPB, lecture des entrées FAT, parcours borné des chaînes de clusters, lecture des répertoires 8.3 et LFN, tests unitaires sur images FAT32 synthétiques.
- **Hors périmètre** : écriture disque, allocation, suppression, modification du VFS.
- La lecture FAT32 doit être fiable et testée indépendamment avant toute mutation (WP2.2-C).

---

## 10. Limites connues et non-garanties

- Pas d'atomicité multi-secteurs ; pas de journal ; pas de transaction.
- Après coupure : clusters orphelins possibles, copies FAT potentiellement divergentes sur clusters non publiés, volume marqué sale, contenu d'un fichier écrasé en place potentiellement partiel.
- Aucune réparation automatique du volume ; `chkdsk`/`fsck.vfat` externe requis pour retrouver l'espace perdu ou réconcilier les FAT.
- Un volume FAT32 monté par SYSTEMES est supposé mono-écrivain. Aucune détection d'accès concurrent externe.
- Pas de cache disque : les performances sont limitées par les I/O synchrones secteur par secteur.
- Pas de support des volumes avec `BytsPerSec != 512`, miroir FAT désactivé, FAT12/16, ou partitions.
- Noms LFN non-UTF-8 (paires de substitution non appariées, caractères hors BMP) ignorés : ils ne sont ni listés ni accessibles. Les noms courts OEM sans LFN sont décodés en CP437 ; un volume utilisant une autre page OEM peut donc afficher des caractères différents, faute d'identifiant de page fiable dans le BPB.

---

## 11. Cas de test normatifs (contre-revue, Révisions 4 à 14)

Chaque constat de la contre-revue (verdict WP2.2-A « changes requested », puis « validation finale suspendue » sur le cycle de vie de `ClnShutBit`) est verrouillé par au moins un cas de test normatif, exécutable en hôte sur `MemoryDisk` (WP2.2-B pour la lecture, WP2.2-C pour l'écriture) avec modèle de coupure à chaque frontière de flush là où l'ordre d'écriture est en jeu. Un cas qui échoue indique une violation de la spécification, pas un changement de comportement à trancher en implémentation. Les cas 1 à 14 verrouillent les corrections de la Révision 4 ; les cas 15 à 18 verrouillent le cycle de vie de `ClnShutBit` et les limites d'atomicité des Révisions 7 et 8 ; les cas 21 à 23 verrouillent les findings de la contre-revue Révision 9 ; les cas 24 à 27 verrouillent les corrections de la Révision 10 ; les cas 28 à 30 verrouillent la Révision 11 ; les cas 31 à 33 verrouillent la Révision 12 ; les cas 34 et 35 verrouillent la Révision 13 ; les cas 36 et 37 verrouillent la Révision 14.

| # | Constat (correction) | Cas de test normatif attendu |
|---|---|---|
| 1 | `HrdErrBit` — 1 = aucune erreur matérielle signalée, 0 = erreur signalée (P1, §5.5, politique corrigée Révision 8) | Monter un volume neuf (`HrdErrBit == 1`, `ClnShutBit == 1`) : `hard_error == false` et volume propre, montage lecture/écriture ; monter un volume avec `HrdErrBit == 0` : `hard_error == true`, **montage lecture seule par défaut**, toute mutation refusée (`ReadOnlyVolume`/`EROFS`) même avec `allow_unclean` seul ; mutation autorisée uniquement avec `allow_hard_error` explicite ; après toute la session, l'entrée 1 des deux FAT conserve un `HrdErrBit` inchangé |
| 2 | Troncature — EOC du dernier cluster conservé avant libération de la queue (P1, §5.3) | Journal d'écritures : sur troncature, l'écriture EOC (FAT#1 puis FAT#0) du dernier cluster conservé précède strictement la première libération de la queue ; aucune écriture n'expose une chaîne qui pointe vers un cluster libéré |
| 3 | Écriture après EOF — zéro-remplissage du trou (P1, §5.3) | Écrire à un offset > EOF ; relire ensuite : tous les octets entre l'ancien EOF et l'offset valent `0x00` ; variante avec trou réparti sur clusters existants et nouveaux (extension) |
| 4 | LFN de longueur multiple de 13 (P2, §4.2) | Créer un fichier dont le nom fait exactement 13 ou 26 unités UTF-16 : la dernière entrée LFN ne contient ni terminateur `0x0000` ni remplissage ; `read_dir` retrouve le nom identique |
| 5 | Ordre du marqueur LFN — `0x40 | N` sur le premier slot physique (P2, §4.2) | Nom multi-entrées LFN : le slot le plus éloigné de l'entrée courte porte `0x40 | N` et le fragment initial du nom ; les ordres décroissent vers l'entrée courte, le slot adjacent portant `1` |
| 6 | Création de fichier vide — `FileSize == 0` ⇒ `FstClus == 0` (P2, §5.3) | `create_file_persistent` sans écriture : entrée de répertoire avec `FstClus == 0` et `FileSize == 0` ; aucune entrée FAT ne référence le fichier ; la première écriture alloue et met à jour `FstClus` |
| 7 | `LstAccDt` — laissé à zéro (P2, §4.5) | Après création et lectures répétées, `LstAccDt` reste `0` ; aucune lecture ne déclenche d'écriture disque |
| 8 | Suppression de répertoire — libération de toute la chaîne (P2, §4.4/§5.3) | Répertoire étendu sur plusieurs clusters : après suppression, **tous** les clusters de sa chaîne sont libres dans FAT#1 et FAT#0, pas seulement le premier |
| 9 | Croissance de répertoire — limite 65 536 entrées (P2, §4.4) | Remplir un répertoire jusqu'à 65 536 entrées : la création d'une entrée supplémentaire échoue avec `NoSpace`/`ENOSPC` sans allocation de cluster |
| 10 | Limite supérieure des clusters — borne `last_cluster <= 0x0FFFFFEF` (P2, §2.1/§3, corrigée Révision 5) | `last_cluster == 0x0FFFFFEF` : volume monté et lu OK (volume maximal valide) ; `last_cluster == 0x0FFFFFF0` (et toute valeur `> 0x0FFFFFEF`) : volume rejeté au montage (`InvalidBootSector`), y compris le débordement de `cluster_count.checked_add(1)` ; volume avec `cluster_count + 1` dans `0x0FFFFFF0..0x0FFFFFF6` : bloqué au montage et non pas seulement au parcours ; chaîne contenant `0x0FFFFFF0..0x0FFFFFF6` : `CorruptChain` |
| 11 | `ATTR_READ_ONLY` — sémantique fichier/répertoire (P2, §4.1/§5.3/§7.3) | Fichier ordinaire `ATTR_READ_ONLY` : lecture autorisée, écriture/troncature/suppression refusées avec `AccessDenied`/`EACCES`, aucune écriture disque. Répertoire `ATTR_READ_ONLY` : création/suppression d'enfants autorisée, suppression du répertoire lui-même refusée ; aucune mutation ne doit effacer l'attribut |
| 12 | Échec de l'écriture ou du flush final du commit — résultat indéterminé (P2, §5.2/§5.7) | Injecter une erreur de `write_sector` sur l'entrée courte de commit puis, séparément, un échec du `flush()` post-commit : l'opération retourne une erreur et jamais un succès. **Si** la *power-fail atomicity* du backend et du support est documentée et établie indépendamment, et si les prérequis ont été flusheés et le marqueur publié en dernier, vérifier que le secteur de commit est ancien ou nouveau. **Sinon**, ne pas exiger l'ancien ou le nouvel état ni l'absence de secteur déchiré ; vérifier uniquement la remontée de l'erreur et l'absence de fausse confirmation de succès. Les tests `MemoryDisk`/virtio-blk simulés ne constituent pas une preuve d'atomicité physique |
| 13 | FSInfo — invalidation advisory avant commit, primaire uniquement (P2, §2.1/§5.6) | Tester `FSInfo = 2`, `BkBootSec = 6` : avant la première mutation FAT ou publication de namespace d'une allocation/libération, seuls `Free_Count`/`Nxt_Free` du primaire `start + 2` sont mis à `0xFFFFFFFF` puis flusheés ; la copie `start + 7` reste inchangée. Injecter un échec write/flush FSInfo : aucune mutation FAT ni commit d'entrée ne suit. Après commit, aucun write FSInfo n'est tenté. Si les signatures primaires sont invalides, aucune écriture FSInfo n'est effectuée.
| 14 | Volumes sans FSInfo/secteur de secours (P2, §2.1) | BPB avec `FSInfo == 0` ou `BkBootSec == 0` : montage rejeté `UnsupportedGeometry` |
| 15 | `ClnShutBit` — ordre du marquage sale : FAT#0 d'abord (P1, §5.4/§5.5, corrections Révisions 7 et 9) | Sur volume propre : vérifier l'ordre FAT#0 → flush réussi → FAT#1 → flush réussi. Une coupure après l'émission de l'écriture FAT#0 mais avant son flush donne un état indéterminé ; après le flush FAT#0 réussi, le remontage doit détecter `unclean == true`, même si FAT#1 n'a pas encore été écrit/flusheé. Aucun test ne doit affirmer l'état durable avant la frontière de flush correspondante |
| 16 | `ClnShutBit` — ordre du rétablissement propre : FAT#0 en dernier (P1, §5.4/§5.5, corrections Révisions 7 et 9) | Fermeture propre : vérifier FAT#1 → flush réussi → FAT#0 → flush final réussi. Après le flush FAT#1, FAT#0 reste `0` et le remontage doit détecter le volume non propre. Après l'émission de l'écriture FAT#0 mais avant son flush final, l'état est indéterminé ; le volume n'est déclaré propre qu'après le flush final réussi. Injecter des coupures/erreurs avant et après chaque frontière |
| 17 | Complétion d'API vs atomicité face à une coupure (P1, §5.2/§5.7, précision Révision 8) | Vérifier séparément : (1) le contrat logiciel de `write_sector` — résultat de l'appel, erreurs et absence de succès prématuré ; (2) les injections de panne sur `MemoryDisk` et virtio-blk — conformité du code au modèle simulé, y compris si le modèle injecte une écriture partielle. **Ces tests ne prouvent pas** la *power-fail atomicity* du périphérique réel. Pour promettre ancien ou nouvel état après coupure, exiger une garantie documentée couvrant le support et la chaîne de stockage effectivement utilisés, plus une qualification matérielle adaptée. Sans cette preuve indépendante, ne pas affirmer qu'un secteur ne peut pas être déchiré ; seule la remontée correcte des erreurs est contractuelle |
| 18 | `ClnShutBit` — barrière avant mutation (P1, §5.3/§5.5, correction Révision 8) | Aucune mutation de contenu ou de métadonnée de fichier ne commence avant la réussite des deux écritures du marquage sale et de leurs flushes (FAT#0 puis FAT#1) ; échec d'une écriture ou d'un flush → session non ouverte en écriture, erreur remontée, zéro écriture de données/métadonnées de fichier avant les deux flushes. **Le secteur d'état du volume peut néanmoins avoir changé** : FAT#0 peut rester marqué sale si son premier flush a réussi ; le test doit accepter cet état et ne pas exiger un disque entièrement inchangé (§5.3/§5.5) |
| 19 | Taille maximale d'un fichier FAT32 (limite `DIR_FileSize` u32, §3) | Avec un périphérique de test suffisamment grand : taille finale `u32::MAX` acceptée si les clusters sont disponibles ; toute tentative de taille `u32::MAX + 1` ou tout débordement de `offset + longueur` est refusé avant la première écriture disque (`NoSpace`/`ENOSPC`), sans modification des données, FAT ou entrée de répertoire |
| 20 | Entrée courte comme marqueur de commit pour LFN (§5.1/§5.3) | Création : les slots LFN sont écrits + flusheés avant l'entrée courte 8.3 ; une coupure avant l'entrée courte ne rend aucun nom visible, mais peut laisser des LFN orphelines et des clusters préalloués orphelins zéro-remplis. Suppression : l'entrée courte est marquée `0xE5` + flusheée avant le nettoyage LFN et la libération FAT ; une coupure après ce commit peut laisser des LFN orphelines et des clusters encore alloués, mais aucun nom court visible. Le journal d'E/S vérifie strictement ces ordres |

| 21 | LFN orphelines — neutralisation avant nouvelle publication (P2, §5.3, contre-revue Révision 9) | Simuler une coupure après le flush des slots LFN d'une création, avant l'écriture de l'entrée courte. Reprendre explicitement le volume en écriture, puis créer une entrée courte adjacente dont le checksum serait identique à celui des slots orphelins. Vérifier que les slots LFN orphelins sont d'abord marqués supprimés (`0xE5`) et flusheés, que la nouvelle entrée courte n'est publiée qu'ensuite, et que l'ancien nom long ne réapparaît jamais. Injecter un échec de l'invalidation/flush : aucune nouvelle entrée courte ne doit être publiée |
| 22 | Unicité du namespace insensible à la casse (P2, §4.3/§6, contre-revue Révision 9) | Dans un même répertoire, après création de `ReadMe.txt`, recherche via `readme.TXT` retrouve la même entrée ; création de `README.TXT` est refusée. Tester aussi collisions croisées LFN↔alias 8.3 et alias↔LFN, y compris après génération d'un alias `~N`. Ajouter des cas Unicode simple case folding C/S selon Unicode 15.1 ; préserver la graphie originale dans `read_dir` et ne pas normaliser les chaînes |
| 23 | Frontières de flush de `ClnShutBit` (P2, §5.5, contre-revue Révision 9) | Pour chaque transition, injecter coupure après l'émission de chaque `write_sector` mais avant le flush, puis après le flush réussi. Avant flush, accepter uniquement un état indéterminé pour le secteur en cours ; après flush FAT#0 réussi au marquage sale, exiger `unclean == true` ; après flush FAT#1 au rétablissement propre mais avant l'écriture FAT#0, exiger encore `unclean == true` ; après écriture FAT#0 avant son flush final, état indéterminé ; seul le flush final réussi autorise `unclean == false` |

| 24 | Troncature à zéro — co-écriture `FileSize = 0` et `FstClus = 0` sans atomicité supposée (P1, §5.2/§5.3) | Avant l'écriture, conserver l'ancien premier cluster et la chaîne validée. Les deux champs sont modifiés dans la même image de secteur et la même requête `write_sector`; seul le flush réussi confirme le commit logique. Injecter un échec `write_sector`, un flush final en erreur et une coupure pendant le secteur : l'opération ne libère jamais l'ancienne chaîne après échec ; l'état de l'entrée est indéterminé et peut être déchiré faute de preuve d'atomicité physique. Après flush réussi, une coupure avant libération laisse une chaîne allouée mais non référencée.
| 25 | Croissance répertoire — déplacement effectif du marqueur de fin (P1, §4.4, contre-revue Révision 10) | Construire un répertoire dont le cluster terminal contient un `0x00` avec moins de slots disponibles que le nombre requis par une entrée LFN + courte. Après croissance, vérifier que tous les slots depuis l'ancien marqueur jusqu'à la fin de l'ancien cluster sont `0xE5` et flusheés avant publication, que le parcours atteint les entrées du nouveau cluster, et que le premier slot après la nouvelle entrée reste `0x00`. Injecter un échec du flush de neutralisation : aucune entrée courte nouvelle n'est visible |
| 26 | BPB `Media` — ensemble légal strict (P2, §2.1, contre-revue Révision 10) | Accepter uniquement `0xF0` ou `0xF8..=0xFF` si la valeur correspond à l'octet bas de `FAT[0]`. Rejeter `0x00`, `0x01`, `0xF1`, `0xF7` et toute autre valeur même si `FAT[0]` contient le même octet |
| 27 | Extension — divergence FAT sur le dernier cluster déjà référencé (P1, §5.4, contre-revue Révision 10) | Injecter une coupure après le flush FAT#1 du lien ancien-dernier-cluster → nouveau cluster, avant le flush FAT#0. Vérifier que FAT#1 peut contenir le nouveau lien tandis que FAT#0 conserve EOC ; les lectures utilisent FAT#0 et voient l'ancienne chaîne/taille publiée. Le test ne doit ni supposer que la divergence est limitée aux clusters non référencés, ni effectuer de réparation automatique |

| 28 | Nom 8.3 à casse mixte — émission LFN pour préserver la graphie (P2, §4.3/§6) | Créer `ReadMe.txt` et vérifier que l'entrée publiée contient un LFN portant exactement cette graphie, plus un alias 8.3 ; une relecture restitue `ReadMe.txt` et non une forme forcée en majuscules/minuscules. Les noms dont chaque composant est uniformément majuscule ou minuscule peuvent rester sans LFN avec les bits NTRes appropriés |
| 29 | Écrasement en place — mise à jour de `WrtTime/WrtDate` (P2, §4.5/§5.3) | Écrire des octets sans augmenter `FileSize` : après flush des données, l'entrée de répertoire est réécrite avec les horodatages de modification mis à jour puis flusheée. Injecter un échec de cette écriture/du flush : l'opération retourne une erreur, mais les données peuvent déjà être modifiées ; le test n'exige ni rollback ni horodatage neuf |
| 30 | FSInfo — échec d'invalidation avant commit (P2, §5.2/§5.6) | Pour une opération d'allocation/libération avec FSInfo primaire valide, injecter un échec `write_sector` puis un échec `flush()` de l'invalidation pré-commit : aucune mutation FAT et aucun commit de namespace ne doivent suivre. Vérifier qu'aucune écriture FSInfo n'est émise après le commit et que la copie de secours reste inchangée |
| 31 | Noms LFN — espaces de bord interdits (P2, §4.2/§6) | Refuser avant toute écriture les noms contenant un espace initial ou final ; accepter un nom avec espace interne et vérifier que son LFN est relu à l'identique. |
| 32 | `ATTR_ARCHIVE` — création et modification de fichier (P2, §4.1/§5.3) | La création d'un fichier ordinaire positionne le bit 5 ; toute écriture et toute troncature positionnent/conservent ce bit dans l'entrée courte publiée. Vérifier qu'un répertoire n'est pas modifié par cette règle de fichier. |
| 33 | Écriture partielle — read-modify-write secteur complet (P1, §5.2) | Pour une écriture de données non alignée, une entrée de répertoire de 32 octets, une entrée FAT et les champs FSInfo, injecter des motifs dans les octets voisins ; vérifier que le secteur complet réécrit conserve exactement tous les octets hors plage modifiée. |
| 34 | Noms courts CP437 — simple case folding Unicode 15.1 (P2, §4.3/§6) | Dans un même répertoire, préparer une entrée courte 8.3 dont un caractère CP437 est `0x8E` (`Ä`) ; une recherche avec le caractère équivalent `ä` (`0x84`) retrouve la même entrée et une création avec cette casse équivalente est refusée. Vérifier aussi le chemin inverse, les collisions LFN↔nom court CP437 et l'absence de modification des octets OEM stockés. |
| 35 | `ATTR_ARCHIVE` — persistance avant écriture en place (P2, §5.3) | Sur un fichier existant dont le bit archive est effacé, journaliser les E/S : l'écriture de l'entrée courte avec le bit 5 positionné et son `flush()` réussi précèdent strictement le premier write de secteur de données, y compris le zéro-remplissage d'un trou. Injecter séparément un échec de `write_sector` et de `flush()` à cette étape : aucune écriture de données ne suit. Si le bit était déjà positionné sur disque, aucune écriture préalable n'est requise. |
| 36 | `ATTR_ARCHIVE` — extension mixte avec allocation (P2, §5.3) | Sur un fichier existant dont `ATTR_ARCHIVE` est effacé et dont l'extension remplace aussi des octets du dernier ancien cluster, journaliser les E/S : le pré-marquage de l'entrée courte et son `flush()` réussi doivent précéder le premier write de données du fichier. Injecter un échec du write et du flush du pré-marquage : aucun write des données du fichier ne suit, même si les nouveaux clusters ont déjà été préparés et liés dans les FAT. Si le bit était déjà positionné, aucun write de pré-marquage n'est requis. |
| 37 | Géométrie — taille maximale de cluster 32 KiB (P2, §2.1) | Avec `BytsPerSec = 512`, accepter `SecPerClus = 64` (32 KiB) et rejeter `SecPerClus = 128` (64 KiB) avec `UnsupportedGeometry` ; rejeter `SecPerClus = 0` et les valeurs non puissances de deux avec `InvalidBootSector`. |


## Addendum d'implémentation — 1er janvier 2027

Cette spécification décrit la cible FAT32 lecture/écriture ; elle ne prouve pas que toutes les opérations sont livrées. Un module FAT32 est présent dans `kernel/src/fat32/` et activé par la feature Cargo `fat32`. L'architecture de boot documente un montage FAT32 en lecture seule ; les écritures persistantes actuelles passent par SYSFS2. Les résultats E2E FAT32 23/23 mentionnés dans le journal de campagne sont historiques et ne sont pas revalidés par le run CI 53127309901. WP2.2-A (spécification/audit) et l'implémentation FAT32 RO ne doivent donc pas être assimilés à WP2.2 FAT32-RW achevé. Toute promotion en RW exige l'implémentation VFS correspondante, les tests d'écriture/flush/récupération et une CI verte sur le SHA exact.