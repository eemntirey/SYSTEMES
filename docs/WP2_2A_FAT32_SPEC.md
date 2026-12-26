# WP2.2-A — Spécification FAT32 lecture/écriture

Date : 2026-12-26
Révision : 1 (2026-12-26) — intégration des exigences de la revue : §9 restructuré (9.1–9.6), validation structurelle §2.1, ordres §5.2/§5.3, indicateurs §5.5.
Branche : `feat/wp2-2-fat32`, depuis `main` à `c03992630e215c47d39390ea2c6a5a032ecf2f1c`.
Statut : spécification à valider avant WP2.2-B — décisions §9 validées en revue (2026-12-26) ; revue complète des deux documents en cours avant implémentation WP2.2-B. Aucun code pilote dans ce document.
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
| Secteur FSInfo | LBA `start + BPB_FSInfo` | Information **non fiable**, voir §5.6 |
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
| 13 | 1 | `SecPerClus` | puissance de 2 dans `1..=128` |
| 14 | 2 | `RsvdSecCnt` | ≥ 1 ; doit contenir `BkBootSec` et `FSInfo` |
| 16 | 1 | `NumFATs` | exactement 2 |
| 17 | 2 | `RootEntCnt` | exactement 0 |
| 19 | 2 | `TotSec16` | exactement 0 |
| 21 | 1 | `Media` | non nul ; doit égaler l'octet bas de `FAT[0]` |
| 22 | 2 | `FATSz16` | exactement 0 |
| 32 | 4 | `TotSec32` | > 0 ; fin du volume ≤ `capacity_sectors()` |
| 36 | 4 | `FATSz32` | > 0 ; capacité FAT ≥ `cluster_count + 2` |
| 40 | 2 | `ExtFlags` | bit 7 (miroir désactivé) = 0, sinon volume rejeté |
| 42 | 2 | `FSVer` | exactement 0 |
| 44 | 4 | `RootClus` | `2 <= RootClus < cluster_count + 2` |
| 48 | 2 | `FSInfo` | dans le secteur réservé, > 0, < `RsvdSecCnt` |
| 50 | 2 | `BkBootSec` | dans le secteur réservé, > 0, ≠ `FSInfo` |
| 510 | 2 | signature | `0x55AA` |

Formules (avec arithmétique vérifiée) :
- `fat_lba = start + RsvdSecCnt`
- `data_start = start + RsvdSecCnt + NumFATs * FATSz32`
- `cluster_count = (TotSec32 - RsvdSecCnt - NumFATs * FATSz32) / SecPerClus`
- `end_lba = start + TotSec32 ≤ capacity_sectors()`

**Écart assumé par rapport à la règle Microsoft** : la règle « FAT32 si `cluster_count >= 65525` » n'est pas imposée, car `mkfs.vfat -F 32` produit des volumes FAT32 valides avec moins de clusters. Le pilote se fonde sur la structure BPB (`FATSz16 == 0`, `FATSz32 > 0`, `RootEntCnt == 0`). `cluster_count` doit être ≥ 1.

**Validation structurelle stricte (conditions validées, décision §9.3)** — en plus du tableau ci-dessus, le montage refuse le volume si l'un des contrôles suivants échoue :

- Champs structurels exclusivement FAT32 : `RootEntCnt == 0`, `FATSz16 == 0`, `TotSec16 == 0` et `FATSz32 != 0` (non nul) ; toute autre combinaison → `UnsupportedGeometry`.
- `FSVer` supporté : exactement 0 ; variante inconnue → `UnsupportedGeometry`.
- `RootClus` dans les limites du volume : `2 <= RootClus < cluster_count + 2` ; `RootClus == 0` ou `1` → `InvalidBootSector`.
- Capacité de la FAT suffisante pour représenter tous les clusters : `FATSz32 * 128 >= cluster_count + 2` (4 octets par entrée, 128 entrées par secteur ; équivalent à `FATSz32 * 512 / 4 >= cluster_count + 2`). Capacité insuffisante → `InvalidBootSector`.
- Cohérence des secteurs réservés : `RsvdSecCnt >= 2`, `FSInfo > 0`, `BkBootSec > 0`, `FSInfo < RsvdSecCnt`, `BkBootSec < RsvdSecCnt`, `FSInfo != BkBootSec` — `FSInfo` et `BkBootSec` dans le secteur réservé.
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
- `FAT[0]` : `0x0FFFFFxx` où `xx` = `Media`. `FAT[1]` (entrée 1) : bits 31..28 réservés et préservés, bit 27 = `ClnShutBit` (1 = arrêt propre, 0 = volume sale), bit 26 = `HrdErrBit` (1 = erreur disque signalée par un outil externe), bits 25..0 = EOC. Le pilote lit ces bits dans FAT#0 et ne modifie jamais `HrdErrBit`.
- Cluster valide : `2 <= c < cluster_count + 2`.
- Valeurs : `0x00000000` libre, `0x0FFFFFF7` mauvais cluster, `>= 0x0FFFFFF8` fin de chaîne (EOC).
- **Toute chaîne est parcourue avec un compteur de clusters visités borné par `cluster_count`.** Une boucle ou un dépassement rend la chaîne invalide (`CorruptChain`), jamais une boucle infinie.
- Le démarrage de cluster stocké dans une entrée de répertoire est sur 32 bits (`FstClusHI << 16 | FstClusLO`) ; seuls les 28 bits bas sont significatifs.
- Un fichier vide a `FstClus == 0` et `FileSize == 0`. Un fichier non vide a `FstClus >= 2` et une chaîne cohérente avec `ceil(FileSize / cluster_bytes)` clusters en lecture ; au-delà, le contenu n'est pas lu.
- Un répertoire a toujours une chaîne non vide ; son champ `FileSize` est ignoré (il vaut 0 sur FAT32).

---

## 4. Répertoires, noms courts 8.3 et noms longs LFN

### 4.1 Entrée courte (32 octets)

| Offset | Taille | Champ |
|---:|---:|---|
| 0 | 11 | nom 8.3 (base 8, extension 3), complété par `0x20` |
| 11 | 1 | attribut (bit 0 lecture seule, bit 1 caché, bit 2 système, bit 3 volume, bit 4 répertoire, bit 5 archive) |
| 12 | 1 | casse 8.3 : bit 3 (0x08) base en minuscules, bit 4 (0x10) extension en minuscules |
| 13..20 | 7 | dates/heures de création et dernier accès |
| 20 | 2 | `FstClusHI` |
| 22..26 | 4 | heure/date de modification |
| 26 | 2 | `FstClusLO` |
| 28 | 4 | `FileSize` (octets) |

- `0x00` en premier octet : fin du répertoire, aucun slot après n'est significatif jusqu'à la fin du cluster.
- `0xE5` : entrée supprimée, slot réutilisable.
- `0x05` en premier octet vaut un octet réel `0xE5` pour le nom 8.3.
- Entrée de volume (`attr & 0x08`, hors LFN) : ignorée à la lecture et jamais réutilisée.
- Un répertoire commence par `.` et `..` ; pour `..`, `FstClus == 0` signifie racine. Le pilote les écrit à la création d'un répertoire et les filtre de `read_dir`.

### 4.2 Entrées LFN

- Attribut `0x0F` (lecture seule + caché + système + volume), `type == 0`, `FstClus == 0`.
- Chaque entrée porte 13 unités UTF-16 : `Name1` (5) à l'offset 1, `Name2` (6) à 14, `Name3` (2) à 28.
- `Ord` : numéro de séquence, bit `0x40` sur la dernière entrée (la plus proche de l'entrée courte physiquement), décroissant vers l'entrée courte ; la position physique est ordre décroissant avant l'entrée courte.
- `Checksum` : somme sur les 11 octets du nom 8.3 : `sum = ((sum & 1) << 7) + (sum >> 1) + octet`, modulo 256. Toutes les entrées LFN d'un nom ont le même checksum et il doit égaler celui de l'entrée courte qui suit.
- Validation d'une chaîne LFN : séquence complète sans trou, dernier bit `0x40` présent sur la première entrée physique, `Ord` cohérent, longueur totale ≤ 255 unités, terminaison par `0x0000` puis `0xFFFF` de remplissage, aucun code de contrôle `0x0001..0x001F`, aucun caractère interdit `" * / : < > ? \ |`, pas de point final, pas de nom `.` ou `..`. Une chaîne invalide rend l'entrée ignorée en lecture (jamais interprétée partiellement) et n'est jamais réutilisée telle quelle à l'écriture.
- **Décodage UTF-16 → UTF-8** : WP2.2 accepte l'ASCII et le BMP hors paires de substitution non appariées. Un nom contenant une unité invalide est ignoré à `read_dir` (entrée absente) et ne peut pas être ciblé par un chemin. Aucun remplacement silencieux.
- **Encodage UTF-8 → UTF-16** : tout nom de fichier créé doit être convertible en unités UTF-16 valides, longueur ≤ 255 unités, sans caractère interdit. Sinon `InvalidName` / `ENAMETOOLONG`.

### 4.3 Génération du nom 8.3 et unicité

- Un nom purement 8.3 valide (base 1..8, extension 0..3, caractères autorisés) est écrit sans LFN, avec les bits de casse à 12 si le nom d'origine est en minuscules.
- Sinon : génération d'un alias 8.3 (premiers caractères significatifs, `~N` numérique) + entrées LFN. L'alias est vérifié unique dans le répertoire ; en cas de collision, `N` est incrémenté. Rejet si l'alias ne peut pas être rendu unique.
- La recherche d'un chemin compare d'abord le nom LFN exact, puis le nom 8.3 (comparaison insensible à la casse ASCII pour 8.3). Les noms en double dans un même répertoire sont refusés à l'écriture.
- Le pilote ne modifie pas la casse d'un nom existant.

### 4.4 Opérations de répertoire

- **Création de répertoire** : choisir un cluster libre, écrire des zéros dans le cluster (flush), l'initialiser (`.` vers lui-même, `..` vers le parent ou 0 si racine, reste à 0x00) (flush), attacher le cluster dans les FAT (§5.4), puis publier l'entrée dans le parent (§5.3).
- **Suppression de fichier** : refusée si un handle VFS ouvert référence l'entrée (`Busy`). Marquer l'entrée courte `0xE5` et les entrées LFN associées `0xE5`, flush, puis libérer la chaîne dans les FAT (§5.3).
- **Suppression de répertoire** : uniquement s'il ne contient que `.` et `..`. Même ordre : retirer l'entrée du parent, flush, libérer le cluster du répertoire.
- **Croissance d'un répertoire** : quand la recherche d'un slot libre échoue, allouer un nouveau cluster, le mettre à zéro, l'attacher à la chaîne du répertoire dans les FAT, flush, puis utiliser ses slots. La fin logique `0x00` doit rester présente après le dernier nom.

### 4.5 Horodatages

- Source : `rtc::now_epoch_seconds()` (`kernel/src/rtc.rs:310`), epoch Unix **UTC**. Le noyau n'a pas de notion de fuseau horaire : les champs FAT sont écrits en UTC, sans conversion.
- Conversion epoch → format FAT (résolution 2 s pour l'heure) : `date = ((année − 1980) << 9) | (mois << 5) | jour`, `heure = (h << 11) | (min << 5) | (sec / 2)`.
- Epoch hors de la plage FAT32 (avant 1980-01-01 ou après 2107-12-31) ou RTC indisponible (`None`) : champs écrits à zéro (valeur « inconnue » acceptée par FAT32). Jamais de panic, jamais de refus d'opération pour un horodatage manquant.
- Champs renseignés : création (`CrtTime`/`CrtDate`) à la création de l'entrée ; modification (`WrtTime`/`WrtDate`) à chaque écriture de données ou de métadonnées de l'entrée ; dernier accès (`LstAccDt`) mis à jour à la création seulement.
- **Une lecture ne modifie jamais le disque** : `LstAccDt` n'est pas actualisé lors des lectures (pas d'écriture cachée derrière une opération de lecture, conformément au principe §5.1).
- Informatif uniquement : aucune logique du pilote (allocation, cohérence, décision de montage, détection de conflit) ne dépend d'un horodatage.

---

## 5. Cohérence, ordre des écritures et récupération après coupure

### 5.1 Principe

FAT32 n'a pas de journal. Le pilote **ne garantit ni atomicité multi-secteurs ni cohérence après coupure sans perte possible**. Il garantit en revanche :
- qu'aucune donnée ou métadonnée n'est publiée comme visible avant que les secteurs dont elle dépend ne soient écrits et flusheés ;
- que chaque opération suit un ordre fixe et testable ;
- que le montage ne tente jamais de réparation destructive.

**Point de commit = écriture de l'entrée de répertoire (ou de la taille) publiant la nouvelle état, après flush des données et des FAT.** Avant ce point, l'ancien état reste visible. Après ce point, la nouvelle état est visible. Une coupure entre deux étapes produit uniquement les états listés au §5.7.

### 5.2 Barrières de flush et erreurs disque

Chaque étape « flush » appelle `SectorDevice::flush()` et vérifie le résultat. Si une lecture, une écriture ou `flush()` retourne une erreur (dont `FlushUnsupported`), l'opération échoue avec `DurabilityUnsupported`/`IoError` **avant** toute publication, et aucune écriture ultérieure de l'opération n'est tentée. Le handle VFS n'avance pas son offset (règle déjà appliquée par `Vfs::write_persistent`). Une erreur disque n'est jamais présentée comme un succès (§5.8).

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

**Création de fichier vide**
1. Choisir un cluster libre en lisant FAT#0 (lecture seule, sans le marquer).
2. Écrire des zéros dans tous les secteurs du cluster, flush.
3. Marquer le cluster dans FAT#1, flush, puis FAT#0, flush.
4. Écrire l'entrée de répertoire (courte + LFN), flush. **Commit.**
- Coupure avant 4 : cluster orphelin (perte d'espace), aucun nom visible, cluster zéro-rempli (aucune fuite de données).

**Écriture dans un fichier existant, sans nouvelle allocation**
1. Écrire les secteurs de données concernés en place, flush.
2. Si la taille augmente, écrire l'entrée de répertoire (taille, et premier cluster si vide), flush. **Commit.**
- Écrasement dans la taille existante : pas d'entrée à réécrire ; contenu partiellement nouveau possible après coupure. Ce n'est pas atomique et ne le sera pas annoncé.
- Coupure entre 1 et 2 en extension : ancienne taille visible, octets au-delà de l'ancienne taille ignorés.

**Extension avec allocation de clusters**
1. Choisir la chaîne de nouveaux clusters libres dans FAT#0 (lecture seule), sans les marquer.
2. Écrire des zéros dans tous les secteurs des nouveaux clusters, flush.
3. Mettre à jour FAT#1 : nouveaux clusters marqués EOC, dernier ancien cluster lié au premier nouveau, flush, puis FAT#0, flush.
4. Écrire les données dans les nouveaux clusters, flush.
5. Écrire l'entrée de répertoire (nouvelle taille), flush. **Commit.**
- Ordre imposé : zéro-remplissage avant toute modification FAT, FAT avant publication ; les données sont écrites après les FAT, avant la publication.
- Les nouveaux clusters ne sont jamais référencés par une entrée visible avant l'étape 5.
- Une coupure avant 3 laisse le fichier intact : les nouveaux clusters sont zéro-remplis et encore libres dans la FAT (aucune fuite de données). Entre 3 et 5, la chaîne FAT peut être plus longue que la taille visible : clusters orphelins zéro-remplis rattachés au fichier (récupérables par un outil externe), pas de corruption des données visibles.

**Troncature (diminution)**
1. Écrire l'entrée de répertoire avec la nouvelle taille, flush. **Commit.**
2. Libérer les clusters au-delà de la nouvelle taille dans FAT#1, flush ; FAT#0, flush.
- Coupure entre 1 et 2 : taille réduite visible, clusters encore marqués occupés (perte d'espace).
- La croissance par troncature suit l'ordre « extension » (§ ci-dessus) avec zéro-remplissage de la zone ajoutée.

**Suppression de fichier**
1. Écrire `0xE5` sur l'entrée courte et ses LFN dans le répertoire, flush. **Commit.**
2. Libérer la chaîne dans FAT#1, flush ; FAT#0, flush.
- Jamais libérer avant le commit : un cluster ne peut pas être réalloué alors que le nom est encore visible.
- Coupure entre 1 et 2 : fichier invisible, clusters perdus jusqu'à réparation externe.

**Création de répertoire**
1. Choisir un cluster libre dans FAT#0 (lecture seule).
2. Écrire des zéros dans le cluster, flush ; écrire `.` et `..`, flush.
3. Attacher le cluster dans FAT#1, flush ; FAT#0, flush.
4. Publier l'entrée (courte + LFN) dans le parent, flush. **Commit.**

**Suppression de répertoire vide**
1. Retirer l'entrée du parent (`0xE5` + LFN), flush. **Commit.**
2. Libérer le cluster dans les FAT, flush.

**Croissance de répertoire** : choisir un cluster libre dans FAT#0, le zéro-remplir, flush, l'attacher dans les FAT (FAT#1, flush, puis FAT#0, flush), puis écrire les entrées. Le lien FAT est publié avant les entrées qui l'utilisent, et le cluster est zéro-rempli avant le lien FAT.

### 5.4 Deux copies de la FAT

- **Ordre unique : écrire FAT#1, flush, puis FAT#0, flush** (invariant Copies FAT, §9.4). Toute publication d'entrée de répertoire ou de taille intervient après les deux flushs.
- **Les lectures et le parcours de chaînes utilisent FAT#0 uniquement** (lecture de référence sur FAT#0, invariant Copies FAT, §9.4).
- Le pilote garantit que FAT#1 et FAT#0 sont mises à jour avec les mêmes valeurs dans le même ordre pour toute opération terminée.
- **Limite explicite** : une coupure entre les étapes 1 et 2 (écriture de FAT#1 puis FAT#0) peut laisser les copies divergentes sur des clusters non encore publiés. Le montage ne compare pas toute la FAT (coût proportionnel à la taille de la FAT sur un pilote synchrone ; non borné pour un gros volume). Une fonction de vérification complète peut être fournie aux tests et à un outil externe, mais **aucune réparation automatique n'est faite**.
- La divergence ne peut concerner que des clusters non référencés par le namespace visible (grâce à l'ordre de publication). Un volume SYSTEMES n'est pas garanti « chkdsk-clean » après coupure.
- `ExtFlags` avec miroir désactivé : volume rejeté (§2.1).

### 5.5 Indicateurs volume sale / arrêt incorrect (`ClnShutBit`, `HrdErrBit`)

- Convention FAT32 (Microsoft) : dans l'entrée 1 de la FAT, bit 27 = `ClnShutBit` (1 = arrêt propre, 0 = volume sale) ; bit 26 = `HrdErrBit` (1 = erreur disque signalée par un outil externe). Le libellé précédent « bit dirty à 1 » était inversé et est corrigé ici.
- Le pilote gère **les deux indicateurs** de l'entrée 1 : bit 27 (`ClnShutBit`, volume sale) et bit 26 (`HrdErrBit`, arrêt incorrect / erreur disque signalée par un outil externe). Toute mise à jour de l'un de ces indicateurs est appliquée de façon cohérente dans les deux copies FAT (FAT#1 puis FAT#0, avec flush après chaque copie) — invariant Copies FAT (§9.4).
- **Volume propre** = `ClnShutBit == 1` et `HrdErrBit == 0` dans FAT#0. Toute autre combinaison rend le volume **sale**. Un volume sale reste lisible en lecture seule.
- Montage en lecture/écriture sur volume propre : avant la première mutation de la session, le pilote écrit l'entrée 1 avec `ClnShutBit = 0` dans **FAT#1 puis FAT#0**, avec flush après chaque copie (§5.4). Il conserve `HrdErrBit` tel quel.
- Fermeture propre du volume : `ClnShutBit` est remis à 1 dans FAT#1 puis FAT#0, avec flush. Si une étape échoue, la fermeture n'est pas annoncée comme propre.
- Montage sur volume sale : **lecture seule par défaut**. Le montage inscriptible exige l'option explicite `allow_unclean`. Cette option permet d'écrire sans réparation : elle **ne rend pas le volume propre** et ne répare aucune métadonnée. À la fermeture propre, `ClnShutBit` est remis à 1 dans les deux copies ; `HrdErrBit` est préservé.
- **Comportement au montage** : volume propre → montage lecture/écriture ; volume sale → montage lecture seule par défaut ; écriture sur volume sale uniquement avec l'option explicite `allow_unclean` ; aucun balayage ni réparation automatique au montage ; un volume sale reste toujours lisible en lecture seule (décision §9.1).
- **État exposé au VFS** : le résultat de `mount_fat32` porte `unclean: bool`, `allow_unclean: bool`, `writable: bool` et la raison de lecture seule. Le VFS expose cet état (par exemple `fat32_mount_state()`). Toute mutation sur un volume sale sans `allow_unclean` est refusée avec `ReadOnlyVolume` (errno `EROFS`, voir §7.3). Aucune réparation automatique n'est effectuée, ni au montage, ni avant/après une mutation.
- Une coupure QEMU (arrêt brutal, `isa-debug-exit`) laisse le volume sale et lisible ; l'écriture suivante exige `allow_unclean` ou un `chkdsk`/`fsck.vfat` externe. C'est le comportement attendu, pas un échec.
- Autoriser l'écriture sur un volume sale ne signifie pas que le volume est réparé : l'état « sale » n'est effacé qu'à la fermeture propre du volume (fin de vie du montage), où `ClnShutBit` est remis à 1 dans les deux copies FAT. L'état du volume (sale, non réparé) est exposé au VFS dès le montage (le backend ne le masque pas).

### 5.6 FSInfo

- Signatures vérifiées : `LeadSig = 0x41615252` (offset 0), `StrucSig = 0x61417272` (484), `TrailSig = 0xAA550000` (508). FSInfo invalide : ignoré, jamais fatal.
- `Free_Count` et `Nxt_Free` sont **advisory**. Le pilote ne s'en sert jamais pour décider qu'un cluster est libre ; seules les entrées FAT font foi.
- Après toute allocation ou libération, le pilote écrit `Free_Count = 0xFFFFFFFF` et `Nxt_Free = 0xFFFFFFFF` (valeur « inconnue » définie par FAT32) dans le FSInfo primaire et sa copie, avec flush. Les champs de comptage ne sont pas maintenus exacts.
- Le pilote peut utiliser `Nxt_Free` comme simple point de départ de recherche dans FAT#0 s'il est plausible (`2 <= Nxt_Free < cluster_count + 2`), sans jamais s'y fier pour la validation.
- Les clusters nouvellement alloués sont zéro-remplis avant toute publication (pas de fuite de données d'un ancien fichier).

### 5.7 Table des états après coupure (par opération)

| Opération | Coupure avant commit | Coupure après commit |
|---|---|---|
| Création | Aucun nom visible ; cluster orphelin possible | Nom visible, fichier vide ou contenu écrit |
| Écrasement en place | Ancienne taille ; contenu partiellement neuf possible | — |
| Extension | Ancienne taille ; clusters orphelins rattachés possibles | Nouvelle taille ; données écrites avant commit |
| Troncature | Ancienne taille | Nouvelle taille ; clusters à libérer encore occupés possibles |
| Suppression | Fichier visible et lisible | Nom masqué ; clusters à libérer encore occupés possibles |
| Création de répertoire | Aucun nom ; cluster orphelin possible | Répertoire vide visible |
| Suppression de répertoire | Répertoire visible | Nom masqué ; cluster à libérer encore occupé possible |
| Croissance de répertoire | Ancien contenu intact ; cluster orphelin possible | Nouvelles entrées visibles |

Aucune de ces coupures ne doit rendre un fichier existant non lisible avec des données d'une autre opération : les clusters ne sont réutilisés qu'après libération confirmée et sont zéro-remplis avant toute réutilisation.

Note : les clusters orphelins du tableau ci-dessus proviennent d'allocations zéro-remplies avant toute marque FAT (§5.2/§5.3) : une coupure ne peut donc jamais exposer l'ancien contenu d'un cluster libéré — seule de l'espace peut être perdue (et, dans le cas de l'extension après écriture des données, des données du fichier lui-même restées invisibles faute de taille publiée).

### 5.8 Invariants verrouillés (conditions validées)

| Invariant | Exigence | Mise en œuvre prévue |
|---|---|---|
| Chaînes FAT | Nombre maximal de clusters parcourus borné par `cluster_count`, détection des boucles et des références invalides (`< 2`, `>= cluster_count + 2`, mauvais cluster, libre dans une chaîne) | Compteur de visites + marquage ou borne ; `CorruptChain` remonté, jamais de boucle infinie |
| Copies FAT | FAT#1 écrite avant FAT#0 pour toute mise à jour, lecteur de référence sur FAT#0 uniquement | Ordre §5.4 appliqué à chaque écriture FAT, y compris entrée 1 et bit dirty |
| Publication | Une entrée de répertoire ne référence jamais une chaîne non initialisée ni des données non flusheées | Ordre §5.3 : zéro-remplissage → FAT#1/#0 flusheées → données → entrée de répertoire |
| Concurrence | Sérialisation des mutations d'un même volume ; un seul écrivain à la fois | Verrou `ROOT` puis verrou `ROOT_DISK` dans cet ordre ; aucune mutation FAT32 hors de ce verrou ; mutations refusées si le volume est sale sans `allow_unclean` |
| Erreurs disque | Une erreur de lecture, d'écriture ou de flush n'est jamais présentée comme un succès | Arrêt immédiat, aucune publication supplémentaire, erreur remontée (§5.2) |

**Cohérence ≠ atomicité** : ces invariants garantissent qu'une entrée publiée ne pointe que vers des données et des chaînes valides, et qu'aucun contenu d'un ancien fichier ne fuit. Ils ne garantissent pas une atomicité multi-secteurs : une coupure pendant une mutation peut laisser des métadonnées partiellement modifiées (clusters orphelins, copies FAT divergentes sur clusters non publiés, volume sale). Aucun mécanisme ne prétend annuler une opération interrompue.

Ces mêmes invariants, avec leurs références, sont réaffirmés et opposables au §9.4.

---

## 6. Noms de fichiers et conversion

- Les noms VFS sont des chaînes UTF-8, sans `/`, sans NUL, sans `.` ni `..`, sans composant vide.
- Convertir en UTF-16 ; longueur ≤ 255 unités. Refuser les caractères interdits FAT32 (`" * / : < > ? \ |`), les codes de contrôle, les points finaux et les noms réservés FAT (`CON`, `PRN`, `AUX`, `NUL`, `COM1..9`, `LPT1..9`, avec ou sans extension).
- Un nom qui ne tient pas dans la limite VFS actuelle renvoie `NameTooLong` / `ENAMETOOLONG`. WP2.2-C/D décide si la limite VFS par composant (actuellement 46 octets pour SYSFS2) est relevée pour FAT32 sans toucher aux règles SYSFS2. Proposition : conserver la limite par composant du VFS pour SYSFS2, ajouter une limite par backend de 255 octets pour FAT32 et vérifier que le tampon de chemin syscall de 255 octets reste cohérent (un chemin complet plus long que 255 octets est déjà refusé par l'ABI).
- La comparaison de noms est exacte sur le LFN ; pour un nom 8.3 sans LFN, la comparaison est insensible à la casse ASCII. Aucun repli silencieux vers un autre nom.
- `.` et `..` ne sont jamais renvoyés par `SYS_READDIR`, et leur création/suppression explicite via l'API est refusée comme pour SYSFS2.

---

## 7. Intégration VFS et syscalls

### 7.1 Backend VFS

- Ajouter un champ FAT32 au VFS (et non un trait général) pour ne pas toucher la logique SYSFS1/SYSFS2. Toutes les méthodes existantes gagnent une branche FAT32 équivalente ; les branches SYSFS restent inchangées.
- Mount : `mount_fat32(volume)` valide le BPB, la FAT[0]/FAT[1] (entrées 0 et 1), la racine (cluster et chaîne lisible) avant de publier le montage. Un volume invalide ne remplace pas un montage existant.
- Concurrence et sérialisation : les opérations FAT32 s'exécutent sous le verrou `ROOT`, et le verrou disque (`ROOT_DISK`) est pris à l'intérieur, dans le même ordre que SYSFS2. Plusieurs mutations d'un même volume ne s'entrelacent jamais : un seul écrivain à la fois, pour toute la durée d'une opération (§5.8). Les lectures concurrentes sont également sérialisées par ces verrous (pas de cache partagé).
- Le périphérique reste possédé par `rootfs` ; le VFS reçoit `&mut D` et `start_lba` comme pour SYSFS2. Pas de cache disque partagé en WP2.2 ; chaque opération lit les secteurs nécessaires.
- Identité d'un fichier ouvert : structure `FatFileRef` (LBA de l'entrée de répertoire, index du slot, premier cluster, taille) relue à chaque opération. `OpenFile` stocke ce descripteur interne à la place de `inode_index` (ou un identifiant de table équivalent). Suppression refusée tant qu'un handle le référence.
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

Mapping vers `VfsError` existant : `NotFound`, `AlreadyExists`, `NotADirectory`, `IsDirectory`, `DirectoryNotEmpty`, `Busy`, `NameTooLong`, `InvalidPath`, `BufferTooSmall`, `IoError`. Ajouts nécessaires si absents : `NoSpace` (volume plein → errno `ENOSPC`), `ReadOnlyVolume` (volume sale sans `allow_unclean` → errno `EROFS`) et distinction interne de `CorruptVolume` / `DurabilityUnsupported` remontés en `IoError` côté syscall. L'état `unclean`/`writable` du volume est exposé au VFS (§5.5). Aucun numéro de syscall nouveau n'est introduit par WP2.2.

### 7.4 Rootfs et détection

- Après les tests de magic `SYSFS2` et `SYSFS1`, `rootfs::mount` tente la validation BPB FAT32 si le secteur 0 porte la signature `0x55AA`. Un échec de validation garde le comportement non fatal actuel.
- Les helpers `*_sysfs2_*` restent intacts. WP2.2-D ajoute des helpers neutres qui aiguillent vers SYSFS2 ou FAT32 selon le backend monté, sans changer les noms de syscalls ni les codes d'erreur.

---

## 8. Découpage WP2.2-B à WP2.2-F

Chaque sous-étape est indépendante, sur la branche `feat/wp2-2-fat32`, avec son propre commit et ses tests. Aucune fusion sur `main` avant CI verte.

| Étape | Contenu | Vérifiable par |
|---|---|---|
| WP2.2-B | Lecture seule : BPB, validation de géométrie/secteur de secours, FAT#0, parcours de chaînes borné, entrées 8.3 et LFN, `read_dir`, `read`, montage FAT32 dans un module isolé | Tests hôtes sur images FAT32 générées ; aucune écriture disque |
| WP2.2-C | Écriture : bit dirty, ordre §5.3, allocation/libération, zéro-remplissage, alias 8.3, création/écriture/troncature/suppression/répertoire, FSInfo « inconnu » | Tests hôtes avec `MemoryDisk` + modèle de coupure à chaque frontière de flush ; comparaison de l'image avec `fsck.vfat`/`mtools` hors CI si disponible |
| WP2.2-D | VFS : champ backend FAT32, identité `FatFileRef`, mapping d'erreurs, montage dans `rootfs` par détection BPB, helpers neutres, syscalls `OPEN/READ/WRITE/CLOSE/READDIR/CREATE/MKDIR/UNLINK/RMDIR/TRUNCATE` | Tests VFS hôtes + tests de non-régression SYSFS2 inchangés |
| WP2.2-E | Persistance QEMU : script deux boots avec image FAT32 créée par `mkfs.vfat -F 32`, boot 1 écrit `persist.txt`, arrêt brutal, boot 2 relit le contenu | Script QEMU + marqueurs de log, contenu comparé au sha256 attendu ; contre-vérification hôte indépendante avec `mtype` (mtools) sur la même image |
| WP2.2-F | Audit final, matrice crash FAT32, tests de régression complets, CI 16 jobs | CI entière verte sur le SHA exact du PR |

### Critères de sortie de chaque étape

- B : aucun volume invalide n'est monté ; aucune boucle de chaîne ne bloque ; les volumes FAT12/16 sont rejetés.
- C : chaque opération respecte l'ordre §5.3, vérifiable par journal d'écritures du disque de test ; aucune écriture hors bornes ; aucune allocation de cluster déjà référencé.
- D : SYSFS2/SYSFS1 inchangés et leurs tests verts ; scénario `create/write/read/close` FAT32 passe depuis le VFS.
- E : contenu de `persist.txt` identique avant/après reboot QEMU ; second boot ne nécessite aucune réparation.
- F : 16/16 jobs verts et aucun test ignoré.

---

## 9. Décisions validées avant WP2.2-B

### 9.1 Décision 1 — Volume marqué sale : montage en lecture seule (validée)

Comportement : volume propre → montage lecture/écriture ; volume sale → montage lecture seule par défaut ; écriture sur volume sale uniquement avec l'option explicite `allow_unclean` ; aucun balayage ou réparation automatique au montage. Écrire sur un volume sale ne le répare pas : l'état (sale, non réparé) est exposé au VFS. Le pilote gère les indicateurs FAT32 de volume sale et d'arrêt incorrect, avec mise à jour cohérente des copies FAT concernées. (Référence : §5.5.)

### 9.2 Décision 2 — Zéro-remplissage des clusters alloués (validée, exigence de sécurité)

Ordre obligatoire : 1. choisir les clusters libres ; 2. écrire des zéros dans tous leurs secteurs ; 3. effectuer le flush requis ; 4. mettre à jour les entrées FAT (toujours FAT#1 puis FAT#0, §5.4) ; 5. publier l'entrée de répertoire ; 6. confirmer le succès de l'opération. Un fichier nouvellement créé ne doit jamais pouvoir lire les anciennes données présentes sur les clusters précédemment libérés. (Références : §5.3, §5.6.)

### 9.3 Décision 3 — Validation structurelle du BPB (validée sous conditions)

Accepter les volumes créés avec `mkfs.vfat -F 32` même avec `cluster_count < 65525`, avec validation structurelle stricte : `RootEntCnt == 0`, `FATSz16 == 0`, `FATSz32` non nul, `FSVer` pris en charge, `RootClus` dans les limites du volume, capacité de la FAT suffisante pour représenter tous les clusters, cohérence des secteurs réservés, des copies FAT et des limites du volume, rejet des débordements arithmétiques et des plages disque invalides. L'acceptation d'un petit volume FAT32 ne doit jamais conduire à accepter une structure FAT12/FAT16 mal interprétée comme FAT32. (Référence : §2.1.)

### 9.4 Invariants verrouillés (opposables à WP2.2-B)

| Invariant | Exigence | Référence |
|---|---|---|
| Chaînes FAT | Nombre maximal de clusters parcourus, détection des boucles et références invalides | §3 |
| Copies FAT | FAT#1 écrite avant FAT#0 ; lecture de référence sur FAT#0 | §5.4 |
| Publication | Une entrée de répertoire ne référence jamais une chaîne non initialisée | §5 (point de commit, §5.1) |
| Concurrence | Sérialisation des mutations d'un même volume | §7.1 (verrous ROOT puis ROOT_DISK) |
| Erreurs disque | Une erreur de lecture, d'écriture ou de flush n'est jamais présentée comme une opération réussie | §1, §5.2 |

Ces invariants sont opposables : tout code de WP2.2-B/C doit les respecter, et ils doivent être couverts par des tests.

### 9.5 Garanties de cohérence vs garanties d'atomicité

Les garanties de cohérence (ordre d'écriture, barrières de flush, invariants §9.4) doivent être distinguées des garanties d'atomicité : FAT32 n'est pas transactionnel. Une coupure pendant une mutation peut laisser des métadonnées partiellement modifiées (états tabulés §5.7). Le pilote, ses commentaires et ses tests ne doivent jamais promettre l'atomicité multi-secteurs.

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
- Noms LFN non-UTF-8 (paires de substitution non appariées, caractères hors BMP) ignorés : ils ne sont ni listés ni accessibles.
