# SYSTEMES — plan de développement de l'OS autonome

Ce document décrit exclusivement les livraisons du système d'exploitation autonome. Il ne définit aucune édition Desktop/Host Windows ni aucun produit parallèle.

## Priorité immédiate — consolider le socle noyau

Le socle mémoire, interruptions et ordonnancement est livré dans `main`. Les branches historiques `feat/k2-7-*` à `feat/k2-11-*` sont périmées (empilées sur un historique antérieur à la suppression de l'ancien environnement Windows) et ne doivent pas être fusionnées : leurs capacités utiles ont été portées et revalidées dans des PR ciblées.

Ordre de travail :

1. Heap dynamique du noyau — livré (PR #49).
2. Découverte ACPI/MADT — livrée (PR #50).
3. Timer Local APIC calibré et horloge monotone — livré (PR #51).
4. Ordonnanceur coopératif puis préemptif, isolation FPU/SIMD — livrés (PR #52, #53, #54).
5. TSS/IST et sommeil/réveil des tâches noyau — livrés (PR #57).
6. Hygiène debug (CRLF réels, console factorisée) — livrée (PR #58, #59).
7. Exceptions reprenables (#BP avec `iretq`) — livrée (PR #60).
8. Espaces d'adressage par processus — livrés (PR #61) ; SMEP/SMAP et helpers uaccess — livrés dans cette PR.
9. T9 — GDT user et transition Ring 3/Ring 0 — implémenté et testé sous QEMU.
10. T10 — SYSCALL/SYSRET et ABI contrôlée — implémenté et testé sous QEMU, mono-cœur.
11. T11 — parseur/chargeur ELF64 statique et lancement du petit ELF intégré — implémenté ; tests hôte et exécution Ring 3 QEMU.
12. T12 — shell UART minimal en Ring 3, avec `SYS_READ` et `SYS_WRITE` — exécuté sous QEMU avec entrée série.
13. T13 — lecture DMA synchrone d'un secteur par virtio-blk PCI legacy/transitional — démontrée sous QEMU.
14. T14 — VFS en lecture seule sur SYSFS — `mount/open/read/close` démontrés depuis le disque virtio QEMU.

SMP complet reste différé jusqu'à validation des étapes A à F. Pour chaque PR : vérifier le HEAD exact, tous les check-runs et la CI complète.

## Priorité immédiate — WP1.3b-FIX (avant WP1.4)

Le contre-audit de WP1.3b a trouvé que le harnais QEMU déclarait PASS alors que `thread_join_test.elf` sortait avec le statut 43. Deux défauts racines, tous deux corrigés dans la branche `fix/wp1-3b-join-validation` :

- **Noyau** : le code de sortie du processus retenu (et rapporté à `waitpid`/au shell) provenait du thread sortant en dernier, pas du thread initial (TID 1). Désormais : code de sortie du processus = code de sortie du thread initial.
- **Observabilité** : le harnais acceptait un marqueur PASS du programme sans preuve de statut. Désormais : `run`/`exec` sans ligne `[run] exited with status` = échec ; tout statut non nul = échec ; `scripts/test_harness_status.py` verrouille le cas « statut 43 malgré marqueur PASS ».

Tests hôte désormais exécutables : `cargo test --lib` (256 passés, 0 échoué) et `cargo test --lib --all-features` (296 passés, 0 échoué) ; règle adoptée : un test compilé n'est pas un test exécuté, et un test exécuté n'est pas nécessairement réussi.

Défauts supplémentaires corrigés lors de l'exécution réelle des tests QEMU : `user_rsp` absent de `Ring3CpuState` (reprise de thread avec la pile d'un autre), course timer/publication de tâche, double mappage de pile explicite `SYS_CLONE`, fuite de slots scheduler et d'états de join au reap, trampoline SMP non réservé sur le build de production. Détail et preuves : `docs/WP1_3B_FIX_REPORT.md`.

Limites restantes avant fusion : concurrence SMP réelle des threads Ring 3 non prouvée (avec `-smp 2`, l'AP 1 démarre mais les AP sont parkés et les threads restent BSP-affines) et CI complète sur rebuild frais — WP1.4 reste **bloquée** jusqu'à ce que ces preuves soient complètes.

## Prochaine priorité immédiate — WP 2.2 FAT32 lecture/écriture

La consolidation du socle noyau (WP1.5b SYSFS2) est close sur `main` à `c0399263`. Le VFS inscriptible, le journal redo, la persistance deux boots et le backend virtio-blk sont livrés. Le prochain Work Package fonctionnel est :

### WP 2.2 — FAT32 lecture/écriture

**Dépend de :** WP1.5b (VFS inscriptible livré). Aucune nouvelle dépendance.

**Résultat vérifiable attendu :**
- Pilote FAT32 : lecture de secteur, interprétation BS/FAT/répertoire, écriture de fichier et création de répertoire.
- Montage FAT32 via le VFS ; `SYS_OPEN`/`SYS_WRITE`/`SYS_READ`/`SYS_CLOSE` sur un fichier FAT32.
- Test QEMU : écrire un fichier sur disque virtio-blk formaté FAT32, arrêter QEMU, redémarrer, relire le fichier et vérifier son contenu (persistance après reboot).
- CI entière verte sur le SHA exact du PR ; pas de régression sur les 16 jobs obligatoires du workflow `kernel.yml`.

**Hors périmètre de ce WP (traités séparément) :** `exec` / chargement ELF depuis VFS (P06), clavier PS/2 (D05), tmpfs/devfs (2.4), et le chantier d'hygiène `.gitattributes`.

---

## Prochaines capacités à livrer

### P1 — mémoire et exécution isolée
- démarrage SMP, structures per-CPU, synchronisation et ordonnancement multicœur ;
- processus utilisateur durables, terminaison et IPC ;
- chargement ELF depuis le VFS plutôt que depuis une image intégrée ;
- gestion récupérable des fautes d'accès et libération des tables de pages.

### P2 — services fondamentaux
- systèmes de fichiers usuels et VFS inscriptible ;
- transport virtio moderne, I/O asynchrone et validation sur matériel ciblé ;
- entrées clavier/souris et shell avec interpréteur de commandes ;
- gestion des périphériques, interruptions et temporisateurs ;
- pile réseau et premiers pilotes réseau.

### P3 — environnement utilisateur natif
- chargeur de programmes et ABI utilisateur documentée ;
- shell natif et outils système ;
- serveur graphique, framebuffer/compositeur et gestionnaire de fenêtres ;
- gestionnaire de fichiers, paramètres et gestionnaire de tâches natifs ;
- applications natives et gestion des utilisateurs/permissions.

### P4 — installation et exploitation
- installateur EFI/ISO avec confirmation et protection contre l'écrasement involontaire des disques ;
- mise à jour atomique, récupération et diagnostic ;
- compatibilité matérielle élargie, documentation et images reproductibles.

## Validation obligatoire

Chaque livraison doit fournir :
- tests unitaires et tests d'intégration pertinents ;
- compilation de la cible noyau `x86_64-unknown-none` ;
- démarrage QEMU/OVMF avec assertions de marqueurs pour les fonctions concernées ;
- CI entièrement verte sur le SHA exact ;
- limites connues clairement documentées.

Les validations QEMU et matériel physique sont deux niveaux distincts. Ne pas déclarer une fonction matériellement validée sans essai sur machine physique.

## Garde-fous

- Le noyau Rust est le cœur du produit ; aucun hôte Windows, navigateur, WebView ou service .NET ne doit être requis pour démarrer SYSTEMES.
- Ne pas présenter des toggles locaux ou des données de démonstration comme des fonctions OS.
- Préserver les composants du noyau déjà fonctionnels ; changements chirurgicaux et PR ciblées.
- Aucun Kilo Code Review.
- Aucune fusion avant CI entièrement verte.
- Si un agent ne dispose pas d'un terminal, il doit indiquer les commandes de vérification à exécuter par l'utilisateur et ne pas prétendre les avoir lancées.


## Priorité active — état vérifié au 1er janvier 2027

La priorité immédiate n'est plus de commencer WP2.2 FAT32-RW sur cette branche : le travail actif est la stabilisation WP1.3b-FIX et la résolution du blocage SYSFS2 Ring 3.

1. Diagnostiquer le timeout du run CI [53127309901](https://github.com/eemntirey/SYSTEMES/actions/runs/53127309901), job `SYSFS2 QEMU two-boot persistence and redo recovery`. Les derniers marqueurs atteints sont l'entrée dans le processus syscall Ring 3 ; aucune cause racine n'est établie.
2. Exploiter la PR #133 d'instrumentation diagnostique sans la traiter comme un correctif.
3. Corriger la cause racine, puis relancer le workflow complet sur un nouveau SHA.
4. Revalider les tests `thread_test.elf` et `thread_join_test.elf`, le nettoyage/reaping, et la concurrence SMP Ring 3 réelle. Un AP simplement démarré puis parqué ne prouve pas la concurrence des threads Ring 3.
5. N'autoriser la fusion que si tous les jobs obligatoires sont verts sur le SHA exact et si les preuves couvrent les scénarios du contrat.

WP2.2 FAT32-RW reste une capacité à traiter ultérieurement ; ne pas la présenter comme priorité active avant la clôture de ces blocages.
