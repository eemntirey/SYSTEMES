# Audit de cohérence documentaire — 1er janvier 2027

## Référence et méthode

- Dépôt : `eemntirey/SYSTEMES`.
- Branche de documentation : `docs/audit-coherence-2027-01-01`.
- Branche de travail source : `fix/wp1-3b-join-validation`.
- HEAD source audité : `83aeef2ba94636191736767b1b1cb4995b6a600b`.
- Arbre source : `a10a2a105233395afa38389e308921803cb44383`.
- Branche principale observée : `main`, HEAD `0f8dfc72c9ca7f19f232340c61e157c3ed3cedbf`.
- CI de référence : [run 53127309901](https://github.com/eemntirey/SYSTEMES/actions/runs/53127309901).

Les documents historiques conservent leur date et leur SHA d'origine. Ils ne sont pas réécrits comme s'ils avaient décrit le HEAD actuel ; un addendum daté indique lorsqu'un statut a évolué. Les contrats de format restent des spécifications, pas des preuves d'implémentation.

## État technique vérifié

Le run 53127309901 comporte 16 jobs : **15 réussis, 1 échoué**. Les jobs UEFI/OVMF, boot de production (avec et sans disque), Ring 3 task termination, tests IST, NX/RX, SMEP/SMAP, scheduler SMP, matrice SMP 1/2/4 CPU et fixture SYSFS2 sont réussis.

Le job échoué est `SYSFS2 QEMU two-boot persistence and redo recovery`. L'étape Ring 3 CREATE/WRITE expire : QEMU status 124, attendu 33. Les derniers marqueurs pertinents sont `SYSTEMES_TEST: Ring 3 SYSFS2 persistence phase write started` puis `SYSTEMES_TEST: entering SYSFS2 Ring 3 syscall process`. La cause racine n'est pas établie.

WP1.3b-FIX reste **PARTIAL**. Les tests hôte et mono-CPU antérieurs ne prouvent pas la concurrence réelle des threads Ring 3 sur SMP. Le démarrage d'un AP puis son parking n'est pas une preuve de concurrence. La PR #133 ajoute de l'instrumentation diagnostique et ne constitue pas un correctif fonctionnel.

État technique complémentaire confirmé dans le code :
- ABI syscall 0–21, dont `SYS_CLONE` (20) et `SYS_JOIN` (21).
- Chaque `Process` possède un `ProcessFileTable`; les opérations syscall passent par la table du processus courant. La preuve E2E concurrente d'isolation de FD reste à compléter.
- FAT32 est présent derrière la feature Cargo `fat32` et son chemin de montage est en lecture seule ; les mutations persistantes concernent SYSFS2.
- Console framebuffer GOP initialisée, contrôleur PS/2 et IRQ1 initialisés dans les scénarios concernés ; cela ne signifie pas bureau graphique natif ni compatibilité universelle.
- Les tâches Ring 3 restent CPU-affines dans les preuves disponibles.
- Aucun démarrage matériel physique n'est revendiqué.

## Documents mis à jour

23 fichiers Markdown existants ont reçu des corrections ou addenda de cohérence :

1. `README.md`
2. `AUTONOMOUS_DEVELOPMENT.md`
3. `SYSTEMES_WINDOWS_FUNCTIONAL_GAP_AUDIT.md`
4. `docs/STATE.md`
5. `docs/PLAN_PROCHAINE_ETAPE.md`
6. `docs/AUTONOMOUS_CAMPAIGN_STATUS.md`
7. `docs/SYSCALL_ABI.md`
8. `docs/SYSTEMES_OS_1_0_IMPLEMENTATION_PLAN.md`
9. `docs/SYSTEMES_OS_BOOT_ARCHITECTURE.md`
10. `docs/SYSTEMES_OS_INTEGRATION_REPORT.md`
11. `docs/WP1_3A_CLONE_VALIDATION_REPORT.md`
12. `docs/WP1_3A_UEFI_PACKAGING_FIX_REPORT.md`
13. `docs/WP1_3B_FIX_REPORT.md`
14. `docs/WP1_3B_THREAD_JOIN_REPORT.md`
15. `docs/WP1_5B_SYSFS2_DESIGN.md`
16. `docs/WP2_2A_FAT32_AUDIT_INTERFACES.md`
17. `docs/WP2_2A_FAT32_SPEC.md`
18. `docs/QEMU_VALIDATION_PROCEDURE.md`
19. `docs/MASTER_PROMPT.md`
20. `docs/KERNEL_PROOF_LEVELS.md`
21. `docs/P0_RING3_SYSCALL_AUDIT.md`
22. `docs/P0_RING3_TASK_TERMINATION_DESIGN.md`
23. `kernel/README.md`

Un nouveau registre d'audit est ajouté : `docs/AUDIT_DOCUMENTATION_2027-01-01.md`.

Les corrections distinguent explicitement les résultats historiques des résultats du HEAD audité, mettent à jour les statuts des syscalls/threads/FAT32, et signalent le dernier échec CI sans inventer sa cause racine.

## Documents conservés comme historiques ou contrats stables

Les 8 documents suivants n'ont pas été réécrits : leur portée est explicitement historique ou leur contenu est un contrat stable qui ne doit pas être modifié pour refléter un état de branche :

- `boot/README.md` — documentation du chargeur UEFI K1.
- `docs/BOOTABLE_KERNEL_ISO_ROADMAP.md` — feuille de route d'architecture, pas un rapport d'état de livraison.
- `docs/CONSOLIDATION_BRANCH_AUDIT.md` — inventaire de branches daté du 26 décembre.
- `docs/CONSOLIDATION_FINAL_REPORT.md` — rapport de consolidation WP1.5b du 26 décembre.
- `docs/K1_BOOT_PROOF.md` — preuve historique du jalon K1.
- `docs/P1-3_BASELINE.md` — baseline QEMU du 8 novembre.
- `docs/SYSFS_FORMAT.md` — contrat stable du format SYSFS v1.
- `docs/AUDIT_FONCTIONNEL_MAIN_C0399263.md` — audit explicitement ancré sur `main` / `c0399263`.

Ces documents ne doivent pas être cités comme preuve du HEAD WP1.3b-FIX.

## Intégration et garde-fous

- Les changements documentaires sont isolés sur `docs/audit-coherence-2027-01-01`, créée depuis le SHA source `83aeef2b`.
- Aucun fichier source Rust, script de test ou workflow CI n'a été modifié dans cette branche.
- `main` n'a pas été modifiée.
- Aucun merge, push forcé, reset ou nettoyage de branche n'a été effectué.
- Aucun PR n'a été créé.
- Le workflow CI de cette branche documentaire n'est pas déclaré vert : seule la CI du SHA source mentionné plus haut a été examinée.

## Verdict

**Audit d'inventaire et de cohérence documentaire effectué ; 23/31 documents existants actualisés, 8/31 conservés volontairement comme références historiques/contrats stables.** Un contrôle éditorial ligne par ligne de chaque document historique n'est pas revendiqué.

La documentation de cette branche reflète maintenant le dernier état connu et expose clairement les limites restantes. La livraison fonctionnelle reste bloquée par le timeout SYSFS2 Ring 3 et par l'absence de preuve de concurrence Ring 3 SMP. Ne pas fusionner WP1.3b-FIX ni déclarer SYSTEMES OS 1.0 livré sur cette base.
