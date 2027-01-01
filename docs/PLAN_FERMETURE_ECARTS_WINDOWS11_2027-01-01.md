# SYSTEMES — plan de fermeture des écarts (2027-01-01)

Branche de travail : `work/systemes-gap-closure-2027-01-01`  
Base : `main` après ajout de l'audit du 1er janvier 2027.  
Audit de référence : `docs/AUDIT_SYSTEMES_VS_WINDOWS11_2027-01-01.md`.

## Mandat

Réduire les 46 critères absents, les 20 partiels et les 2 non vérifiés sans dégrader les 14 critères livrés. L'audit est une photographie historique au SHA `f2436a73b028611f3b5b0ed88e00ccddcc205091`; chaque lot doit commencer par revalider ses constats sur le HEAD de cette branche.

**Important :** ce plan ne déclare aucun écart corrigé. Un statut ne change qu'après code compilé, tests ciblés, preuve QEMU/CI et contre-audit sur le SHA candidat.

## Découpage en lots indépendants

| Lot | Branche fille / PR suggérée | Contenu | Critère de sortie |
|---|---|---|---|
| F0 | `audit/verify-baseline-2027-01` | Rejouer inventaire des modules, syscalls, limites, CI et preuves ; corriger la matrice si elle diverge du code actuel. | Rapport de baseline signé par SHA, commandes et résultats réels. |
| F1 | `fix/source-module-hygiene` | Résoudre `rtc.rs` et `keyboard.rs` : intégrer seulement si les API et invariants sont prêts, sinon déplacer/supprimer explicitement ; contrôle CI des fichiers Rust non déclarés. | Aucun source orphelin non justifié ; tests compilés comptabilisés. |
| F2a | `feat/ioapic-irq-routing` | Abstraction IOAPIC, routage IRQ configurable, masquage/démasquage et EOI ; tests de tables et QEMU. | IRQ de test reçue de façon déterministe sans casser APIC/SMP. |
| F2b | `feat/ps2-keyboard-input` | Contrôleur 8042, scan codes, traduction minimale, ring buffer/file d'événements ; gestion timeout/erreurs. | Saisie clavier QEMU vérifiée sans console série. |
| F2c | `feat/framebuffer-text-console` | Rendu texte bitmap, clipping, scroll, couleurs et verrouillage ; conserver UART comme diagnostic. | Texte visible dans capture QEMU automatisée, tests de rendu hôte. |
| F3 | `feat/user-exec-waitpid` | Chargement ELF depuis VFS, exec, attente/reaping observable, code de sortie, erreurs ABI et tests isolation. | Programme SYSFS2 lancé depuis disque et waitpid récupère son statut. |
| F4 | `feat/user-runtime-memory-api` | Contrat mmap/munmap/brk, runtime Rust no_std minimal, allocator utilisateur, horloge utilisateur. | Exemple applicatif séparé du noyau compile et tourne en Ring 3. |
| F5a | `feat/fat32-readonly` | FAT32 RO conforme à la spec gelée, montage, lookup, read, readdir et tests malformés. | Image FAT32 QEMU lue ; aucune écriture ; SYSFS1/2 inchangés. |
| F5b | `feat/fat32-write` | Écriture FAT32 bornée, ordonnancement flush, erreurs et tests crash cohérents avec les garanties documentées. | Écriture puis reboot/relecture QEMU ; pas de promesse d'atomicité non prouvée. |
| F6a | `feat/pci-enumeration` | Énumération PCI, BAR I/O/MMIO, capabilities et limites sûres. | Tests config PCI et découverte QEMU reproductibles. |
| F6b | `feat/ahci-nvme` | Pilote disque AHCI puis NVMe, un seul protocole à la fois. | Lecture/écriture sur périphérique émulé + test QEMU, sans régression virtio. |
| F6c | `feat/xhci-hid` | xHCI puis HID clavier/souris. | Énumération USB et événements d'entrée QEMU documentés. |
| F7 | `feat/virtio-net-ipv4` | virtio-net, ARP, IPv4, ICMP ; puis UDP/TCP, DHCP/DNS/sockets en sous-PR. | Requête DNS puis HTTP automatisée sous QEMU. |
| F8 | `feat/minimal-window-system` | Entrée pointeur, surfaces, compositeur et fenêtres minimales. | Deux fenêtres déplaçables avec test QEMU. |
| F9 | `feat/system-administration-basics` | Permissions/identités, services, journaux persistants, installateur et mises à jour atomiques. | Installation reproductible et rollback vérifié. |

## Ordre d'exécution et parallélisme

1. F0 est obligatoire avant toute implémentation : il valide que la photographie d'audit correspond encore au code.
2. F1 peut avancer en parallèle de la conception F2, mais F2a précède F2b.
3. F2b et F2c sont deux PR séparées ; l'intégration utilisateur n'est annoncée qu'après leur assemblage et test QEMU commun.
4. F3 ne démarre qu'après audit de l'ABI et du VFS existants ; F4 dépend de F3 et des contrats mémoire validés.
5. F5a précède F5b. Ne pas réutiliser le journal redo SYSFS2 comme journal FAT32.
6. F6a précède F6b et F6c. F7, F8 et F9 dépendent des interfaces précédentes.
7. Les branches filles partent de cette branche de plan, ou de la dernière branche intégrée explicitement approuvée. Pas de branches parallèles qui modifient les mêmes fichiers noyau sans contrat partagé.

## Contrat obligatoire de chaque PR

- Décrire le problème et les critères d'audit concernés (IDs exacts).
- Inventorier les fichiers/API existants avant modification ; pas de réécriture large ni de code supposé.
- Définir les invariants, limites et erreurs avant le code.
- Garder le diff minimal et isolé ; pas de nettoyage opportuniste.
- Ajouter tests unitaires/hôte, tests négatifs, test QEMU si matériel/boot/ABI concerné.
- Exécuter les commandes de validation sur le SHA candidat et conserver les sorties/artefacts.
- Vérifier l'ensemble des workflows requis, pas seulement le job modifié.
- Faire une contre-revue indépendante ; corriger tous les findings P0/P1.
- Mettre à jour la matrice d'audit avec preuves et liens ; sinon garder le statut précédent.
- Ne pas fusionner si CI rouge, preuve manquante, test flaky non expliqué ou régression.
- Ne jamais pousser directement sur `main` depuis une branche de travail.

## Registre de suivi

| Lot | État initial | Branche | PR | SHA validé | CI/QEMU | Contre-audit |
|---|---|---|---|---|---|---|
| F0 | À faire | — | — | — | — | — |
| F1 | À faire | — | — | — | — | — |
| F2a | À faire | — | — | — | — | — |
| F2b | À faire | — | — | — | — | — |
| F2c | À faire | — | — | — | — | — |
| F3 | À faire | — | — | — | — | — |
| F4 | À faire | — | — | — | — | — |
| F5a | À faire | — | — | — | — | — |
| F5b | À faire | — | — | — | — | — |
| F6a | À faire | — | — | — | — | — |
| F6b | À faire | — | — | — | — | — |
| F6c | À faire | — | — | — | — | — |
| F7 | À faire | — | — | — | — | — |
| F8 | À faire | — | — | — | — | — |
| F9 | À faire | — | — | — | — | — |

## Première action

Commencer par F0. Le rapport source indique expressément que ses vérifications n'ont pas rejoué compilation, tests ni CI. Il serait donc incorrect de commencer à modifier les pilotes ou l'ABI en prenant ces constats comme vérité actuelle sans les confirmer.
