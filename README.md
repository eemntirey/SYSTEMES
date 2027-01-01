# SYSTEMES — système d’exploitation autonome

SYSTEMES est un projet de système d’exploitation indépendant, libre d’utilisation et destiné à démarrer directement sur un ordinateur compatible, sans dépendre de Windows.

## Objectif

Construire un OS x86_64/UEFI complet, avec ses propres composants :

- noyau autonome Rust `no_std` ;
- gestion de la mémoire physique et virtuelle ;
- interruptions, horloge, ordonnanceur et multitâche ;
- espaces utilisateur, processus, appels système et IPC ;
- pilotes matériels et gestion des périphériques ;
- VFS et systèmes de fichiers persistants ;
- pile réseau ;
- interface graphique native, gestionnaire de fenêtres et applications ;
- comptes, permissions, installation, mises à jour et récupération.

**Le livrable final est un OS amorçable directement depuis un support EFI/ISO sur un PC physique.** Une interface exécutée dans un navigateur ou hébergée par Windows ne constitue pas SYSTEMES OS.

## Architecture du système

```
boot/       Chargeur UEFI x86_64
kernel/     Noyau Rust no_std
userland/   Services et applications en espace utilisateur
image/      Construction des images EFI/ISO
docs/       Architecture, contrats et preuves de validation
```

Les anciens composants d'interface et d'intégration Windows présents dans l'historique du dépôt ne constituent ni une édition du produit, ni une cible de livraison. Ils ne doivent pas être utilisés comme substitut au noyau, aux pilotes ou à l'interface native de SYSTEMES OS.

## État et validation

Le noyau dispose d'une chaîne de démarrage UEFI validée sous QEMU/OVMF. Le développement des primitives CPU, mémoire, interruptions et multitâche se poursuit.

Les niveaux de validation doivent toujours être distingués :

1. compilé ;
2. tests unitaires/hôtes réussis ;
3. démarrage et tests QEMU/OVMF réussis ;
4. démarrage validé sur matériel physique.

Un test QEMU ne constitue pas une preuve de compatibilité matérielle générale. Ne jamais annoncer une fonctionnalité comme terminée sans preuve adaptée.

### Boot normal (sans feature de test)

Le noyau compilé avec `--features ""` enchaîne : `SYSTEMES_KERNEL_OK` → UART COM1 → montage
optionnel du système de fichiers SYSFS sur virtio-blk → shell userland. Un disque absent ou
illisible n'arrête pas le noyau : le diagnostic est affiché et le shell démarre sans système
de fichiers.

Reproduction locale (Linux ou WSL) : `scripts/qemu-boot.sh --disk --input 'Z'`, puis lecture de
`build/uefi/debug.log` et `build/uefi/serial.log`. Marqueurs attendus :
`SYSTEMES: serial UART initialized`, `SYSTEMES: SYSFS root mounted from virtio-blk`,
`SYSTEMES: userland shell ready`, puis le prompt `> ` sur la console série.

## Développement

Les contributions doivent viser directement les composants de l'OS autonome. Chaque livraison doit apporter une capacité vérifiable, des tests automatisés et une documentation concise.

- Aucun composant simulé ne doit être présenté comme matériel ou service réel.
- Aucun test ne doit être déclaré exécuté sans l'avoir réellement lancé.
- Aucune fusion avant une CI entièrement verte sur le HEAD exact.
- Aucune revue Kilo Code.
- Respecter les licences des composants tiers.

## Gratuité

SYSTEMES doit rester gratuit à utiliser, sans activation payante, abonnement ou verrouillage des fonctions essentielles. Les licences des dépendances tierces restent applicables.

## Documentation

- [Feuille de route du noyau et de l'ISO bootable](docs/BOOTABLE_KERNEL_ISO_ROADMAP.md)
- [Programme d'accélération](https://github.com/eemntirey/SYSTEMES/issues/45)


## État vérifié au 1er janvier 2027

**Base documentaire de cet addendum :** branche de travail `fix/wp1-3b-join-validation`, HEAD `83aeef2ba94636191736767b1b1cb4995b6a600b`. Cet état n'est pas intégré à `main`.

Le dernier workflow GitHub Actions observé est le run [53127309901](https://github.com/eemntirey/SYSTEMES/actions/runs/53127309901), sur le même SHA. Résultat : **15 jobs réussis, 1 job échoué sur 16**. Les validations UEFI/OVMF, boot shell de production (avec et sans disque), tests SMP 1/2/4 CPU, tâches Ring 3 et tests matériels NX/RX/SMEP/SMAP/IST listés dans ce run ont réussi.

Le job échoué est `SYSFS2 QEMU two-boot persistence and redo recovery`. Son étape `Run Ring 3 CREATE/WRITE persistence across two independent QEMU boots` expire après 240 secondes : QEMU retourne 124 au lieu du code attendu 33. Les derniers marqueurs atteints sont `SYSTEMES_TEST: Ring 3 SYSFS2 persistence phase write started` puis `SYSTEMES_TEST: entering SYSFS2 Ring 3 syscall process`. Aucun marqueur de retour de syscall ou de fin de programme n'est observé dans cette trace.

**Verdict :** WP1.3b-FIX reste PARTIAL et la branche n'est pas prête à fusionner. La validation mono-CPU du join ne démontre pas la concurrence Ring 3 SMP. La persistance SYSFS2 Ring 3 a en outre une régression/blocage observé dans le run ci-dessus. La cause racine de ce blocage n'est pas encore prouvée. La PR #133 ajoute de l'instrumentation diagnostique ; elle ne constitue pas un correctif fonctionnel.

Ne pas confondre les preuves historiques de tests locaux/e2e réussis mentionnées plus bas avec le dernier état CI. Les deux informations sont conservées avec leur SHA et leur portée.
