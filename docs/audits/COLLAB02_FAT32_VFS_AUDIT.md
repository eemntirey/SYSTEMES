# COLLAB-02 — Audit FAT32 et intégration VFS

## Verdict

**Intégration partielle, en lecture seule et conditionnelle.** Le backend `Fat32Root` est relié au VFS pour `open`, `read` et `read_dir`, mais plusieurs défauts fonctionnels affectent ce chemin. L'écriture FAT32 se trouve dans une API séparée (`Fat32Fs`) qui n'est pas connectée aux opérations persistantes du VFS et présente des blocages de sûreté et de cohérence. Il ne faut pas la raccorder au VFS en l'état.

Cet audit est documentaire : aucune correction du noyau, des scripts ou des workflows n'a été apportée.

## Base et validation

- Branche d'audit : `audit/fat32-vfs-integration`
- `origin/main` et `HEAD` au départ : `7752c0aebbba60bd48fbeb63640fb2914554c82e`
- Test exécuté depuis cette base : `cargo test --manifest-path kernel/Cargo.toml --lib --features fat32 'fat32::'`
- Résultat : **39 réussis, 0 échec**, 257 tests filtrés.
- Aucun test QEMU / régression Phase H n'a été exécuté dans le cadre de cet audit.

## Constats

### 1. Bloquant avant toute activation des écritures : une référence ouverte pointe vers le secteur 0

Dans [`open_file`](../../kernel/src/fat32/file.rs#L684), les `FatFileRef` créés pour les fichiers et répertoires enfants contiennent `dir_entry_lba: 0` et `slot_offset: 0`. Les fonctions qui modifient l'entrée utilisent ensuite `file.dir_entry_lba` comme secteur, notamment [`ensure_archive_bit`](../../kernel/src/fat32/file.rs#L315) et [`update_file_entry`](../../kernel/src/fat32/file.rs#L280). Une écriture ou troncature d'un fichier existant par cette API peut donc écrire dans le secteur de boot FAT32 au lieu du secteur d'entrée de répertoire.

**Impact actuel :** le chemin VFS FAT32 est en lecture seule et n'appelle pas cette API d'écriture. **Impact si intégrée sans correction :** risque de corruption du secteur de boot. Il faut conserver l'emplacement réel et stable de l'entrée dans la référence de fichier avant de brancher ces opérations.

### 2. Défaut du chemin VFS actuel : lire un fichier vide échoue

[`Fat32Root::read_file_at`](../../kernel/src/fat32/root.rs#L170) rejette `first_cluster < 2` avant de vérifier si `offset >= size`. Or la spécification du projet définit un fichier vide par `FstClus == 0` et `FileSize == 0` ([spécification §4.1](../WP2_2A_FAT32_SPEC.md#L98)). Le premier read VFS d'un tel fichier renvoie donc `IoError`, alors qu'il devrait renvoyer EOF (`Ok(0)`).

Les tests ciblés couvrent EOF sur un fichier non vide, mais aucun fichier vide ([tests de `root.rs`](../../kernel/src/fat32/root.rs#L651)).

### 3. Validation de montage incomplète : capacité du périphérique et arithmétique

La spécification exige que la fin du volume soit dans `capacity_sectors()` et que les calculs de géométrie soient vérifiés (§2.1, §8). Pourtant, [`read_and_validate_bpb`](../../kernel/src/fat32/bpb.rs#L65) ne vérifie pas la capacité du périphérique ni la plage `start_lba + TotSec32`. Elle effectue aussi des multiplications et additions non vérifiées lors du calcul de capacité FAT et des limites de régions ([lignes concernées](../../kernel/src/fat32/bpb.rs#L219)).

Un BPB qui déclare un volume plus grand que le support peut ainsi passer une partie de la validation de montage, puis échouer au premier accès hors plage. Des champs extrêmes peuvent également faire déborder les calculs avant la décision de validité. Rejeter le volume au montage avec des opérations `checked_*` et des bornes relatives à la capacité réelle.

### 4. Une chaîne de répertoire trop longue est présentée comme une liste valide et partielle

Dans [`list_dir_entries`](../../kernel/src/fat32/root.rs#L251), atteindre `max_steps` provoque un `break`, puis la fonction renvoie les entrées accumulées comme un succès ([retour après la boucle](../../kernel/src/fat32/root.rs#L311)). Une chaîne cyclique ou dépassant la borne peut donc faire apparaître un répertoire tronqué comme valide. Le VFS peut alors renvoyer une liste incomplète ou `NotFound` pour un enfant situé après la partie lue, au lieu de signaler la corruption.

La borne protège contre une boucle infinie, mais son dépassement doit remonter une erreur de chaîne corrompue, pas simuler une fin de répertoire.

### 5. L'API d'écriture séparée n'est pas prête pour l'intégration VFS

Outre les références de fichier pointant vers le secteur 0 (constat 1), les opérations de création et d'écriture ne satisfont pas encore les exigences de la spécification :

- [`find_free_slots`](../../kernel/src/fat32/dir.rs#L248) renvoie un offset cumulé sur la chaîne du répertoire. [`create_file`](../../kernel/src/fat32/file.rs#L374) l'utilise comme offset local au cluster retourné pour calculer le secteur ; après le premier cluster, l'adresse calculée peut être incorrecte.
- Quand aucun slot n'est libre, `find_free_slots` renvoie `DirectoryFull` ([`dir.rs`](../../kernel/src/fat32/dir.rs#L292)). Les créateurs propagent cette erreur sans appeler le helper [`grow_directory`](../../kernel/src/fat32/file.rs#L650) : un répertoire plein ne peut donc pas grandir via ces chemins.
- [`write_file`](../../kernel/src/fat32/file.rs#L85) écrit à l'offset demandé sans mettre à zéro le trou entre l'ancienne fin et cet offset. Une écriture partielle dans un cluster relit puis conserve les octets qui s'y trouvaient ; lorsque la taille augmente, ces octets peuvent devenir visibles. La spécification exige le zéro-remplissage du trou (§5.3).
- [`truncate_file`](../../kernel/src/fat32/file.rs#L198) refuse explicitement l'extension d'un fichier (`InvalidGeometry`) ; cette API ne couvre donc pas le contrat d'extension décrit par la spécification.

Ces opérations ne sont actuellement pas exposées par le VFS FAT32. Les raccorder sans traiter ces points créerait des erreurs de données et de namespace.

### 6. La comparaison de noms est plus limitée que le contrat documenté

Le VFS résout les composants FAT32 avec [`names_equal_ci`](../../kernel/src/fat32/lfn.rs#L336), mais [`simple_case_fold`](../../kernel/src/fat32/lfn.rs#L324) ne gère que l'ASCII et une partie du Latin-1. La spécification demande le *simple case folding* Unicode 15.1 pour les LFN et les alias 8.3 (§4.3, §6). Pour les caractères non couverts, deux graphies équivalentes selon ce contrat peuvent ne pas résoudre vers la même entrée ; les collisions de noms peuvent aussi ne pas être détectées de façon uniforme.

## État de l'intégration et limites de portée

- Le montage VFS FAT32 est actuellement **lecture seule** : `open`, `read` et `read_dir` sont routés vers `Fat32Root`. Les mutations persistantes du VFS utilisent le backend SYSFS2, pas `Fat32Fs` ([dispatch VFS](../../kernel/src/vfs.rs#L120), [mutations persistantes](../../kernel/src/vfs.rs#L321)).
- La fonctionnalité est optionnelle et désactivée par défaut (`default = []`, feature `fat32`). Les images ou builds qui doivent démarrer sur FAT32 doivent activer explicitement cette feature.
- Le chemin de détection et le montage exigent le texte exact `FAT32   ` dans le champ BPB de type ([détection rootfs](../../kernel/src/rootfs.rs#L83), [montage](../../kernel/src/fat32/root.rs#L62)). Si cette restriction est une politique volontaire du projet, elle devrait être documentée comme profil accepté ; sinon, elle réduit la compatibilité des volumes dont la géométrie est valide mais dont ce champ diffère.
- Le montage depuis le secteur 0 correspond au profil raw-volume décrit par le projet. La prise en charge d'une table de partitions n'est pas considérée comme manquante dans cet audit.
- Les erreurs FAT32 `ReadOnlyVolume` et `NoSpace` sont actuellement converties en `IoError` par le mapping VFS ([mapping](../../kernel/src/fat32/mod.rs#L292)). Avant d'exposer les mutations ou des résultats d'erreur FAT32 aux appels système, définir une correspondance compatible avec l'ABI VFS.

## Décision proposée

1. Stabiliser d'abord le chemin **lecture seule** : accepter les fichiers vides, valider la géométrie contre la capacité réelle avec arithmétique vérifiée, et remonter les chaînes de répertoire corrompues comme erreurs.
2. Garder l'écriture désactivée dans le VFS. Choisir ensuite une intégration qui conserve l'identité et l'emplacement des entrées FAT32, et traiter croissance des répertoires, trous d'écriture, extension et correspondance des erreurs.
3. Ajouter des tests ciblés pour ces cas, puis valider le disque de régression FAT32 sous QEMU avec la feature réellement activée.

**Conclusion :** la base permet une expérimentation VFS FAT32 en lecture seule, mais n'est pas prête pour une intégration générale ni pour l'activation des écritures.
