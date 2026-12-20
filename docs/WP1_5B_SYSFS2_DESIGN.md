# WP1.5b — SYSFS inscriptible : format et invariants

## Portée

WP1.5b ajoute une version persistante et inscriptible du format natif SYSFS. Les images `SYSFS1` restent montables en lecture seule : aucune conversion implicite ni écriture destructive n'est autorisée. Le VFS choisit explicitement les capacités du format monté.

Le format cible est `SYSFS2`, toujours à secteurs/blocs de 512 octets et avec des enregistrements d'inode de 64 octets compatibles avec la représentation logique existante (mode, taille, premier bloc, nombre de blocs, nom UTF-8 borné à 46 octets).

## Disposition SYSFS2

Le disque est une séquence de secteurs logiques de 512 octets :

1. Secteur 0 : superbloc SYSFS2 versionné, avec capacité totale, nombre d'inodes, index de la racine, offsets et longueurs des bitmaps, du journal, de la table d'inodes et de la région de données, génération et checksum.
2. Bitmaps d'inodes et de blocs : un bit par inode / bloc de données ; bit à 1 = réservé.
3. Journal redo à taille fixe : en-tête de transaction, liste bornée de couples (LBA cible, image complète du secteur), puis marqueur de commit. Les entrées et le marqueur sont écrits puis synchronisés avant l'application des secteurs cibles. Après application, une seconde synchronisation précède l'effacement du marqueur. Au montage, une transaction commise est rejouée idempotemment avant toute lecture des métadonnées.
4. Table d'inodes : enregistrements de 64 octets, avec extent de données contigu (premier bloc + nombre de blocs).
5. Région de données : blocs de 512 octets ; les répertoires contiennent des indices d'inodes u32, comme SYSFS1.

Les offsets sont calculés avec arithmétique vérifiée et doivent être monotones, non chevauchants et contenus dans la capacité déclarée. La taille du système de fichiers est bornée par la capacité du périphérique et par la limite mémoire de montage actuelle jusqu'à ce que le montage direct par blocs soit livré.

## Allocation

- L'inode racine est réservé en permanence.
- Les bitmaps sont l'unique source d'autorité pour la disponibilité des inodes et blocs.
- L'allocation de données recherche un extent contigu ; elle ne renvoie jamais un bloc déjà marqué occupé.
- La libération vérifie les bornes et l'état réservé avant de modifier le bitmap.
- Un fichier vide a une taille, un premier bloc et un nombre de blocs nuls.
- Le nombre de blocs d'un fichier doit être exactement suffisant ou supérieur à `ceil(size / 512)`; les blocs inutilisés de l'extent restent réservés jusqu'à leur libération.
- Une croissance qui ne trouve pas d'extent contigu échoue avec ENOSPC sans modifier le namespace ni les métadonnées publiées.
- Un répertoire ne peut être supprimé que s'il est vide ; les entrées référencent des inodes valides et chaque inode non-racine est référencé par un seul parent dans cette version.

## Invariants de cohérence

1. Les offsets et longueurs du superbloc ne débordent pas et ne se chevauchent pas.
2. Aucun extent ne sort de la région de données.
3. Aucun bloc ni inode alloué n'est attribué à deux objets.
4. La taille d'un fichier ne dépasse jamais la capacité de son extent.
5. Chaque entrée de répertoire pointe vers un inode alloué, valide et nommé ; aucun doublon de nom n'existe dans un même répertoire.
6. Les métadonnées ne deviennent visibles qu'après commit journalisé.
7. Un échec d'écriture avant commit laisse l'état précédent visible ; un échec après commit est récupérable par rejeu.
8. Une opération `sync` réussit uniquement si le périphérique confirme une vraie barrière de persistance ; sinon elle retourne Unsupported et ne prétend jamais être durable.
9. SYSFS1 reste strictement en lecture seule et conserve son comportement de parsing et de lecture historique.

## Ordre de transaction

Pour chaque mutation, les blocs de contenu nouveaux sont écrits avant le journal et synchronisés. Les secteurs de métadonnées modifiés sont ensuite enregistrés dans le journal redo ; le commit est synchronisé ; les secteurs cibles sont appliqués et synchronisés ; enfin le marqueur de commit est invalidé et synchronisé. Le rejeu est idempotent et vérifie le checksum de chaque image de secteur.

Les écritures de données existantes peuvent être partiellement visibles en cas de coupure pendant l'écrasement du contenu, mais les métadonnées restent structurellement valides. Une atomicité complète du contenu applicatif (type POSIX crash-atomic write) n'est pas revendiquée.

## Découpage d'implémentation

- WP1.5b-1 : ce contrat de format, allocation, journal et invariants.
- WP1.5b-2 : parsing/validation SYSFS2 et primitives mutables de création, allocation, écriture, troncature et répertoire.
- WP1.5b-3 : opérations VFS `create`, `write`, `truncate` et gestion des erreurs/offsets.
- WP1.5b-4 : backend bloc persistant, journal, flush virtio-blk et récupération au montage/redémarrage.
- WP1.5b-5 : ABI Ring 3, validation des buffers utilisateur, tests hôtes et scénarios QEMU write → reboot → reread.

Aucune étape n'est déclarée terminée sur la seule base de la présence d'une API : chaque tranche doit avoir des tests de contrat et une CI verte sur le SHA exact.
