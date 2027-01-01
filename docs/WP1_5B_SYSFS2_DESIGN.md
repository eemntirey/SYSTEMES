# WP1.5b — SYSFS2 : spécification binaire normative

## 1. Compatibilité et unités

SYSFS1 reste strictement en lecture seule. Son en-tête, sa table d'inodes de 64 octets et son interprétation historique ne changent pas. Aucun montage SYSFS1 ne peut être promu implicitement en montage inscriptible.

SYSFS2 utilise des secteurs logiques de 512 octets. Tous les entiers sont little-endian. Tous les offsets de régions et LBA sont exprimés en secteurs depuis le début du volume. Le volume est une image contiguë dont la taille est exactement `total_blocks * 512`. Toute addition/multiplication de validation est vérifiée avant conversion en index mémoire.

## 2. Superbloc SYSFS2 (secteur 0)

Le magic occupe 6 octets. Les champs sont aux offsets suivants ; les octets non attribués doivent être nuls.

| Offset | Taille | Champ | Règle |
|---:|---:|---|---|
| 0 | 6 | magic | ASCII `SYSFS2` |
| 6 | 4 | version | 2 |
| 10 | 4 | block_size | 512 |
| 14 | 4 | total_blocks | taille totale du volume |
| 18 | 4 | inode_count | supérieur à zéro |
| 22 | 4 | root_inode | index inférieur à inode_count |
| 26 | 4 | inode_bitmap_start | LBA de début |
| 30 | 4 | inode_bitmap_blocks | capacité >= ceil(inode_count / 4096) |
| 34 | 4 | data_bitmap_start | LBA de début |
| 38 | 4 | data_bitmap_blocks | capacité >= ceil(data_blocks / 4096) |
| 42 | 4 | journal_start | LBA de début |
| 46 | 4 | journal_blocks | exactement 10 dans la version 2 |
| 50 | 4 | inode_table_start | LBA de début |
| 54 | 4 | inode_table_blocks | capacité >= ceil(inode_count * 64 / 512) |
| 58 | 4 | data_start | LBA de début |
| 62 | 4 | data_blocks | nombre de blocs de données |
| 66 | 8 | generation | compteur monotone de génération validée |
| 74 | 4 | checksum | CRC-32/ISO-HDLC du secteur entier, champ checksum mis à zéro pendant le calcul |

Régions obligatoires, dans cet ordre strict et sans chevauchement : superbloc [0,1), bitmap inodes, bitmap données, journal, table d'inodes, données. Les débuts doivent correspondre exactement à la fin de la région précédente ; les éventuels secteurs de remplissage sont inclus dans les longueurs des régions. La fin de la région de données doit être égale à `total_blocks`. Les bits au-delà de `inode_count` ou `data_blocks` dans le dernier secteur bitmap doivent être à 1 (réservés).

Le checksum utilise CRC-32/ISO-HDLC (polynôme réfléchi `0xEDB88320`, init `0xFFFFFFFF`, xorout `0xFFFFFFFF`). Un checksum invalide rend le volume invalide.

## 3. Bitmaps

Chaque bitmap est une suite de bits little-endian dans chaque octet : le bit 0 de l'octet 0 représente l'index 0. Un bit à 1 signifie alloué/réservé ; 0 signifie libre.

- L'inode racine doit être alloué.
- Chaque inode alloué doit avoir un enregistrement valide.
- Un inode libre doit avoir un enregistrement entièrement nul.
- Un bloc de données ne peut appartenir qu'à un seul extent alloué.
- Les bits hors capacité logique sont réservés.
- L'allocation d'extent est first-fit contigu ; en cas d'échec, aucune métadonnée publiée ne change.

## 4. Inodes (64 octets)

Les champs sont identiques à SYSFS1 afin de conserver la représentation logique : mode u16 à 0, taille u32 à 2, premier bloc de données u32 à 6, nombre de blocs u32 à 10, nom UTF-8 de 46 octets à 14. Le bit de mode 0 indique un répertoire ; aucun autre bit n'est défini en version 2.

Les inodes non-racine doivent avoir un nom non vide, UTF-8 valide, sans slash, NUL, `.` ni `..`. La racine est le seul inode sans parent. Un fichier vide a taille, premier bloc et nombre de blocs égaux à zéro. Pour tout inode, `block_count >= ceil(size / 512)`, extent borné dans la région de données ; pour un répertoire, la taille est un multiple de 4 et son contenu est une liste d'indices u32 little-endian. Les octets après la taille logique n'ont aucune signification.

Au montage, le validateur vérifie les inodes alloués, leurs extents, l'absence de chevauchement des extents, les références de répertoire vers des inodes alloués, l'absence de doublons de noms par répertoire, l'unicité du parent de chaque inode non-racine et l'absence de cycle. Les répertoires ne peuvent pas contenir leur propre index ni l'index racine comme enfant.

## 5. Journal redo (10 secteurs)

Le journal permet une transaction limitée à huit secteurs de métadonnées cibles. La version 2 n'accepte pas les transactions dépassant cette limite ; l'opération doit échouer avant toute écriture de journal.

- Secteur J+0 : en-tête de transaction. Magic `S2JHDR\0\0` à 0..8, version u32 à 8, génération u64 à 12, nombre d'images u32 à 20 (1..8), puis huit couples (target_lba u32, image_crc32 u32) à partir de 24. Le checksum CRC-32 du secteur complet est à 88..92, calculé champ checksum à zéro.
- Secteurs J+1 à J+8 : images complètes des secteurs cibles, dans l'ordre de l'en-tête.
- Secteur J+9 : marqueur de commit. Magic `S2JCOM\0\0` à 0..8, génération u64 à 8, checksum de l'en-tête u32 à 16, checksum CRC-32 du secteur de commit à 20..24, calculé champ checksum à zéro. Un secteur de commit nul signifie aucune transaction commise.

Les cibles peuvent être des secteurs du superbloc (exactement une fois), des bitmaps, de la table d'inodes ou des données de répertoire ; elles ne peuvent viser le journal ou les données ordinaires des fichiers. L'image du superbloc porte la génération incrémentée et est validée atomiquement avec les autres métadonnées. Les LBA doivent être uniques dans une transaction. Les CRC de chaque image, l'en-tête, le commit et les bornes des cibles sont vérifiés avant rejeu.

## 6. Ordre de transaction et récupération

Les données de fichier nouvellement allouées sont écrites avant la transaction de métadonnées. Pour les mutations, l'ordre obligatoire est : écrire les nouveaux contenus ; flush ; écrire l'en-tête et les images redo ; flush ; écrire le marqueur commit ; flush ; appliquer les images cibles ; flush ; invalider le marqueur commit ; flush. La génération du superbloc est mise à jour dans la même transaction que les autres métadonnées.

Au montage, un commit valide est rejoué de façon idempotente avant toute exposition du volume. Un commit invalide ou incohérent rend le volume en erreur (pas de tentative de réparation destructive). Un flush non pris en charge interdit de déclarer une opération durable : le backend retourne Unsupported et ne confirme pas la mutation persistante.

La version 2 garantit la cohérence des métadonnées après récupération, mais pas l'atomicité du contenu d'un fichier écrasé en place en cas de coupure pendant l'écriture des blocs de données. Une croissance écrit les nouveaux blocs avant le commit de la nouvelle taille et du nouvel extent.

## 7. Limites et invariants

- Taille du volume bornée par le périphérique et par la limite de montage mémoire actuelle.
- Arithmétique vérifiée pour chaque offset, longueur, LBA et conversion.
- Aucun chevauchement de région, extent ou allocation.
- Aucun inode/bloc réutilisé avant libération validée.
- Aucun changement de namespace visible avant commit.
- Une erreur avant commit conserve l'ancien namespace ; une transaction commise est rejouable.
- Pas de suppression de répertoire non vide.
- Les chemins absolus interdisent composants vides, `.`, `..` et NUL.
- SYSFS1 demeure lisible et immuable.

## 8. Découpage d'implémentation

- WP1.5b-1 : spécification binaire et invariants (ce document).
- WP1.5b-2 : parsing/validation SYSFS2, accès mutable à l'image, bitmaps, allocation d'inodes/extents, create/write/truncate et mise à jour des répertoires en mémoire.
- WP1.5b-3 : opérations VFS et gestion des offsets/erreurs.
- WP1.5b-4 : journal, backend bloc, flush et récupération après redémarrage.
- WP1.5b-5 : syscalls Ring 3, validation des buffers utilisateur et scénarios QEMU écriture → reboot → relecture.

Une étape n'est terminée qu'après tests ciblés et CI verte sur le SHA exact. La couche mémoire de WP1.5b-2 ne prétend pas assurer la persistance disque : celle-ci appartient à WP1.5b-4.


## Note de portée — 1er janvier 2027

Ce document définit le format et les invariants normatifs de SYSFS2 ; il ne constitue pas une preuve de réussite de chaque scénario d'exécution actuel. Le backend SYSFS2 RW/journalisé reste le format inscriptible principal, mais le dernier run CI 53127309901 sur `fix/wp1-3b-join-validation` échoue sur la persistance Ring 3 CREATE/WRITE par timeout QEMU. Les invariants de format ne sont pas invalidés par cet échec ; la validation d'intégration reste PARTIAL jusqu'à correction et CI complète verte.