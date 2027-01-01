# COLLAB-01 — Audit du blocage SYSFS2 Ring 3

## Résumé

Sur le SHA audité, le scénario CI d’écriture SYSFS2 en Ring 3 réussit, mais le redémarrage de vérification reste bloqué. Le montage SYSFS2 de vérification se termine; le blocage survient ensuite, après le marqueur d’entrée dans le processus Ring 3 et avant toute trace du premier syscall `SYS_OPEN`.

La meilleure localisation démontrable est donc la transition initiale entre le contexte noyau du test et l’exécution utilisateur. Les traces disponibles ne permettent pas de départager un blocage dans l’interruption `int 0x41`, une sélection/restauration de contexte Ring 3, ou un défaut utilisateur avant l’entrée dans le dispatcher syscall. Elles ne démontrent pas un défaut du format SYSFS2 ni un blocage dans le traitement du syscall `SYS_OPEN`.

## Périmètre et base

- Branche d’audit : `audit/sysfs2-yield-root-cause`
- `origin/main` relevé avant l’audit : `7752c0aebbba60bd48fbeb63640fb2914554c82e`
- Aucun fichier du noyau, script ou workflow n’a été modifié.
- Sources examinées : test Ring 3 SYSFS2, ordonnanceur, dispatcher APIC/interruptions, dispatcher syscall, appel du test dans `main`, script QEMU de persistance.
- Preuve d’exécution : GitHub Actions [run #913](https://github.com/eemntirey/SYSTEMES/actions/runs/53136445194), SHA `7752c0aebbba60bd48fbeb63640fb2914554c82e`, job **SYSFS2 QEMU two-boot persistence and redo recovery**.

## Faits observés

1. Le job termine la phase `write`, calcule le hash du disque (`d49229d4d8eafffd6cdf31a03ab71bb0720f2e15dfd5ec33d65df6119c4e4f6a`), puis commence un nouveau boot `verify` sur cette même image.
2. Pendant `verify`, les marqueurs `SYSFS2 root mount entering` et `rootfs SYSFS2 load complete` sont présents. Le marqueur `Ring 3 SYSFS2 persistence phase verify started` suit.
3. Le dernier marqueur fonctionnel est `entering SYSFS2 Ring 3 syscall process`. QEMU expire à 240 secondes avec le code 124; le script attendait le code debug-exit 33.
4. Aucun marqueur `SYSTEMES_TRACE: SYS_OPEN enter`, `SYSTEMES_TRACE: SYS_OPEN return`, exception CPU ou `SYSTEMES_KERNEL_FAIL` n’est présent après le marqueur d’entrée.
5. Le programme `verify` commence par `SYS_OPEN`, puis `SYS_READ`, `SYS_CLOSE`, et enfin `SYS_EXIT` ([sysfs2_ring3_test.rs](../../kernel/src/sysfs2_ring3_test.rs#L51)). Le dispatcher imprime `SYS_OPEN enter` dès qu’il a dispatché ce premier appel ([syscall.rs](../../kernel/src/syscall.rs#L1138)).

## Analyse du chemin de blocage

Le test publie son processus, active les interruptions et attend son état terminal en appelant `scheduler::yield_now()` ([sysfs2_ring3_test.rs](../../kernel/src/sysfs2_ring3_test.rs#L352)). En dehors des tests hôte, cette fonction exécute `int 0x41` ([scheduler.rs](../../kernel/src/scheduler.rs#L1504)); le dispatcher APIC route le vecteur vers `scheduler::on_yield` ([apic.rs](../../kernel/src/apic.rs#L537)), qui appelle le chemin commun `schedule` ([scheduler.rs](../../kernel/src/scheduler.rs#L1142)).

L’absence de trace `SYS_OPEN enter` situe le blocage avant l’entrée observable dans le premier syscall. L’hypothèse prioritaire est donc le premier transfert de contrôle vers le thread Ring 3 (ou l’exécution utilisateur précédant son premier syscall), pas la lecture du fichier elle-même. La réussite de la phase `write` montre que le montage, la persistance et le mécanisme de lancement ne sont pas globalement défaillants; elle n’exclut toutefois pas un défaut propre à la séquence de code `verify`.

Le message `AP startup failed; continuing with BSP scheduler, error=no-application-processors` précède le montage et le lancement du test. Le noyau continue explicitement sur le BSP et atteint le processus de test; ce message seul ne constitue donc pas une explication suffisante du blocage.

## Limite de conclusion

La CI ne possède pas de marqueur à l’intérieur de `process_thread_entry` ni autour de l’appel `enter_user_mode`. Avec les traces actuelles, il est impossible de conclure si :

- le `yield` ne rend pas le contrôle au processus;
- le scheduler sélectionne le processus mais la restauration de son contexte/état CPU n’atteint pas son entrée;
- l’entrée utilisateur commence, mais une instruction ou une faute se produit avant `SYSCALL`;
- ou la trace syscall manque pour une autre raison.

En particulier, le succès du montage et l’absence de trace `SYS_OPEN enter` ne prouvent ni ne réfutent un défaut interne dans `SYS_OPEN`: le dispatcher n’a pas été observé à ce point.

## Étape de diagnostic recommandée

Avant de modifier le mécanisme d’interruption, relancer uniquement la phase `verify` avec des marqueurs distincts et non ambigus à ces frontières : publication du task, juste avant/après `yield_now`, entrée de `process_thread_entry`, juste avant/après `enter_user_mode`, entrée syscall, puis entrée `SYS_OPEN`. Ajouter aux marqueurs de scheduler l’index de tâche et son état avant/après la sélection.

Interprétation attendue :

- `yield begin` sans `yield returned` : examiner l’interruption `0x41`, son frame et le retour de `schedule`;
- `yield returned` sans entrée `process_thread_entry` : examiner la sélection du slot et le contexte synthétique retourné;
- entrée `process_thread_entry` sans entrée syscall : examiner la restauration CR3/GS/TSS et l’IRET vers le programme utilisateur;
- entrée syscall sans `SYS_OPEN enter` : examiner la validation du frame syscall;
- `SYS_OPEN enter` observé : tracer ensuite, séparément, la validation du chemin, le verrou rootfs et l’opération VFS.

Le branche distant `debug/sysfs2-ring3-verify-stall` contient déjà un commit de diagnostic (`c9a0a5a8c08b5eccd14d864c3046e3440244486f`) qui ajoute `task published` et les marqueurs avant/après le premier yield. Il n’apporte pas encore de preuve d’exécution dans ce rapport; ajouter le marqueur d’entrée de `process_thread_entry` reste nécessaire pour distinguer le retour du yield de l’entrée réelle en Ring 3.
