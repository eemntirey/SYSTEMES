# Audit SYSTEMES face à Windows 11 — 1er janvier 2027

> Source : rapport fourni « Audit_SYSTEMES_vs_Windows11_2027-01-01.docx ».  
> Référence auditée : branche `main`, commit `f2436a73b028611f3b5b0ed88e00ccddcc205091` (29 décembre 2026).  
> Ce document conserve les constats du rapport source. Il ne prétend pas que les tests ont été rejoués.

## 1. Verdict

SYSTEMES dispose d'un socle noyau x86-64 réel (UEFI, mémoire protégée, SMP, Ring 3, SYSFS2 persistant et journal redo), mais n'est pas encore un OS utilisable sans console série. Le blocage prioritaire est l'interaction matérielle : clavier, routage des IRQ externes et console texte framebuffer.

| Statut source | Critères | Part |
|---|---:|---:|
| Livré | 14 | 17 % |
| Partiel | 20 | 24 % |
| Absent | 46 | 56 % |
| Non vérifié | 2 | 2 % |
| **Total** | **82** | **100 %** |

Les preuves mentionnées dans le rapport sont QEMU/OVMF. L'auteur du rapport n'a pas recompilé le noyau, rejoué les tests ni vérifié les exécutions CI GitHub. Les statuts « Livré » reprennent donc les preuves rapportées par le dépôt, pas une nouvelle exécution indépendante.

## 2. Évolution depuis le 25 novembre

- ABI : 9 à 14 appels système (0–13).
- SYSFS2 : create/write/mkdir/unlink/truncate, journal redo et persistance rapportée sur deux boots QEMU.
- Virtio-blk : lecture, écriture et flush.
- Descripteurs : table par processus.
- Threads noyau : identité, espace partagé, entrée Ring 3 et préemption timer.
- FAT32 : spécification seule, aucun pilote dans `kernel/src`.
- `rtc.rs` et `keyboard.rs` : signalés comme fichiers non déclarés dans un module, donc non compilés dans l'état audité.

## 3. Matrice des 82 critères

Les libellés et statuts ci-dessous reproduisent la matrice du rapport. « Non vérifié » ne signifie ni présent ni absent : une preuve manque.

### B — Démarrage, noyau et mémoire

| ID | Fonction | Statut | Constat source |
|---|---|---|---|
| B01 | Démarrage UEFI x64 | Livré | Chargeur UEFI C, BootInfo, GOP, RSDP ACPI ; boot QEMU/OVMF rapporté en CI. |
| B02 | Noyau protégé Ring 0/Ring 3 | Livré | Noyau Rust no_std x86_64-unknown-none. |
| B03 | Exceptions CPU, IDT, piles IST | Livré | #BP reprenable, #PF/#GP Ring 3 récupérés, IST pour #DF/NMI/#MC. |
| B04 | Mémoire physique | Livré | Allocateur de frames, 128 plages maximum. |
| B05 | Mémoire virtuelle et protections | Livré | Espaces privés, NX, W^X, CR0.WP, SMEP/SMAP ; jobs QEMU négatifs rapportés. |
| B06 | Tas noyau | Partiel | Tas statique fixe de 1 Mio, non extensible. |
| B07 | SMP : démarrage des AP | Livré | INIT/SIPI, matrice QEMU 1/2/4 CPU ; limite déclarée de 64 CPU. |
| B08 | Ordonnanceur multicœur | Partiel | Préemption, files par CPU, work-stealing et migration noyau ; 8 tâches max, Ring 3 attaché au BSP. |
| B09 | Shootdown TLB distant | Partiel | IPI + ACK prouvés sur 2/4 CPU ; invalidation d'une traduction Ring 3 active sur AP non démontrée. |
| B10 | Horloge monotone et timer | Livré | Timer Local APIC calibré à 100 ticks/s. |
| B11 | Horloge murale RTC | Absent | `rtc.rs` non déclaré dans un module, donc non compilé selon le rapport. |
| B12 | ACPI | Partiel | RSDP, XSDT/RSDT et MADT uniquement ; pas de FADT, DSDT ni AML. |
| B13 | Interruptions externes IOAPIC/PIC/MSI | Absent | PIC masqué ; IOAPIC découvert mais non programmé ; aucun routage IRQ externe. |
| B14 | Arrêt, redémarrage, veille | Absent | Aucun mécanisme logiciel. |
| B15 | Secure Boot, TPM 2.0, démarrage mesuré | Absent | Chargeur non signé, aucune prise en charge. |

### P — Processus, threads et ABI utilisateur

| ID | Fonction | Statut | Constat source |
|---|---|---|---|
| P01 | Exécution Ring 3 | Livré | CPL3, SYSCALL/SYSRET par CPU, ELF64 statique. |
| P02 | Cycle de vie tâches Ring 3 | Livré | Terminaison non retournante, reaper différé, libération mémoire. |
| P03 | Table de processus | Partiel | 8 processus maximum ; création réservée au noyau. |
| P04 | Threads | Partiel | 8 threads/processus, espace partagé et préemption Ring 3 ; pas d'API utilisateur, TLS ou futex. |
| P05 | fork | Absent | Aucun dispatch ; le commit a5c89e5 ne contient pas l'appel annoncé. |
| P06 | exec depuis disque | Partiel | Chargeur ELF présent, mais init/shell embarqués ; pas de chargement depuis VFS. |
| P07 | waitpid/zombies | Absent | Code de sortie conservé côté noyau, aucun syscall d'attente. |
| P08 | Appels système | Partiel | 14 syscalls (0–13), ABI v1, errno négatifs ; pas POSIX. |
| P09 | mmap/brk utilisateur | Absent | Aucun dispatch ni allocateur utilisateur. |
| P10 | Descripteurs fichiers | Partiel | Table par processus, 16 max ; OPEN/READ/WRITE/CLOSE/READDIR, pas dup/pipe/ioctl. |
| P11 | IPC | Absent | Pas de pipes, signaux ni mémoire partagée. |
| P12 | Temps utilisateur | Partiel | SYS_UPTIME à 100 Hz ; pas clock_gettime/nanosleep. |
| P13 | Répertoire courant | Absent | Chemins absolus uniquement. |
| P14 | Préemption et FPU/SIMD | Livré | Timer, FXSAVE64/FXRSTOR64 ; XSAVE/AVX absents. |

### S — Stockage et systèmes de fichiers

| ID | Fonction | Statut | Constat source |
|---|---|---|---|
| S01 | Pilote disque | Partiel | virtio-blk legacy BAR E/S, synchrone ; pas NVMe/AHCI/virtio moderne/IRQ. |
| S02 | Système natif inscriptible | Livré | SYSFS2 create/write/truncate/unlink/mkdir/rmdir ; blocs 512 octets, noms 46 octets max. |
| S03 | Durabilité/coupures | Livré | Journal redo, barrières flush et récupération au démarrage ; matrice de pannes hôte rapportée. |
| S04 | Persistance après reboot | Livré | Preuve QEMU deux boots rapportée dans CI. |
| S05 | VFS | Partiel | Une seule racine SYSFS1 RO ou SYSFS2 ; 16 fichiers ouverts max. |
| S06 | rename/stat/liens | Absent | Absents du VFS et des deux systèmes de fichiers. |
| S07 | Permissions/propriétaire/horodatages | Absent | Pas UID/GID ni dates ; inode limité au type/mode. |
| S08 | FAT32 lecture/écriture | Absent | Spécification révision 14 seulement ; PR #130 documentaire. |
| S09 | Cache de blocs | Absent | Aucun cache ; écritures par blocs de 512 octets. |
| S10 | tmpfs/devfs/procfs | Absent | Absents ; PR #83 non fusionnée. |
| S11 | Montages multiples, MBR/GPT | Absent | Absents. |
| S12 | Vérification/réparation fsck | Partiel | Rejeu du journal au boot ; aucun outil de vérification. |
| S13 | NTFS/exFAT/ext4 | Absent | Absents, hors périmètre déclaré. |

### D — Pilotes et matériel PC

| ID | Fonction | Statut | Constat source |
|---|---|---|---|
| D01 | PCI/PCIe | Partiel | Découverte ciblée virtio-blk seulement ; pas d'énumération générale/BAR MMIO/capabilities/MSI. |
| D02 | NVMe | Absent | Aucun pilote. |
| D03 | AHCI/SATA | Absent | Aucun pilote. |
| D04 | USB xHCI | Absent | Aucun pilote. |
| D05 | Clavier PS/2 | Absent | `keyboard.rs` stub non compilé, poll() renvoie 0 ; pas IRQ1. |
| D06 | USB HID clavier/souris | Absent | Aucun pilote. |
| D07 | Souris/pointeur | Absent | Aucun chemin d'entrée. |
| D08 | Console série 16550/COM1 et 0xE9 | Livré | Seul canal interactif d'entrée/sortie selon le rapport. |
| D09 | Affichage framebuffer GOP | Partiel | Framebuffer transmis ; barre colorée de 12 px au boot, pas de texte/pilote. |
| D10 | GPU accéléré | Absent | Aucun pilote. |
| D11 | Audio | Absent | Aucun pilote. |
| D12 | Compatibilité PC physique | Non vérifié | Preuves QEMU/OVMF seulement ; aucune matrice physique. |

### N — Réseau

| ID | Fonction | Statut | Constat source |
|---|---|---|---|
| N01 | Carte Ethernet | Absent | Pas de pilote virtio-net/e1000/RTL. |
| N02 | ARP, IPv4/IPv6, ICMP | Absent | Aucune pile. |
| N03 | TCP/UDP/sockets | Absent | Aucun transport ni ABI sockets. |
| N04 | DHCP/DNS | Absent | Aucun client. |
| N05 | TLS/pare-feu | Absent | Absents. |
| N06 | Wi-Fi/Bluetooth | Absent | Absents, explicitement reportés. |

### G — Interface graphique et expérience utilisateur

| ID | Fonction | Statut | Constat source |
|---|---|---|---|
| G01 | Serveur graphique/compositeur | Absent | Aucun. |
| G02 | Gestionnaire de fenêtres | Absent | Aucun. |
| G03 | Bureau/barre des tâches/menu Démarrer | Absent | Aucun. |
| G04 | Explorateur de fichiers | Absent | Aucun. |
| G05 | Terminal | Partiel | Shell série assembleur : help, uptime, ls, cat, echo, exit. |
| G06 | Paramètres système | Absent | Aucun. |
| G07 | Polices/Unicode/clavier/langues | Absent | Aucun. |
| G08 | Accessibilité/DPI/multi-écrans | Absent | Aucun. |

### E — Écosystème, sécurité et administration

| ID | Fonction | Statut | Constat source |
|---|---|---|---|
| E01 | Bibliothèque C/runtime Rust utilisateur | Absent | Aucun. |
| E02 | SDK/chaîne d'outils applications | Absent | Aucun. |
| E03 | Gestionnaire de paquets | Absent | Aucun. |
| E04 | Comptes/authentification | Absent | Aucun. |
| E05 | Permissions/ACL/UAC | Partiel | Isolation Ring 3 et NX/SMEP/SMAP ; pas de permissions fichiers ni privilèges. |
| E06 | Sandbox applicative | Partiel | Isolation espace d'adressage ; pas de restriction des syscalls. |
| E07 | Gestionnaire de services | Absent | Aucun. |
| E08 | Journaux/diagnostics | Partiel | Marqueurs série et 0xE9 ; pas de journal persistant. |
| E09 | Mises à jour | Absent | Aucune. |
| E10 | Récupération WinRE | Absent | Aucune. |
| E11 | Installateur | Partiel | La CI fabrique une image de test ; pas d'installateur. |
| E12 | Chiffrement disque/antivirus | Absent | Aucun. |
| E13 | Compatibilité Win32/WSL/Android | Absent | Aucune, hors périmètre. |
| E14 | Endurance 72 heures | Non vérifié | Aucun test d'endurance documenté. |

## 4. Constats majeurs

- **F1 — FAT32 :** 14 révisions de spécification, aucun code pilote. Recommandation source : geler la spécification révision 14, livrer FAT32 RO et ses tests QEMU, puis l'écriture.
- **F2 — Interaction :** shell limité à COM1 ; aucun clavier opérationnel ni console texte framebuffer. Priorité recommandée : IOAPIC IRQ1, contrôleur 8042, file d'événements, police bitmap, test QEMU sans port série.
- **F3 — Sources orphelines :** `rtc.rs` et `keyboard.rs` non déclarés ; ajouter un contrôle CI pour les modules Rust non déclarés et vérifier que chaque test est réellement compilé.
- **F4 — Plafonds :** 8 processus/tâches, 8 threads/processus, 16 fichiers/processus et handles VFS, heap noyau 1 Mio, SYSFS1 64 Kio, noms SYSFS2 46 octets, chemins 255 octets, 64 CPU. À documenter et lever par étapes.
- **F5 — Documentation :** remplacer l'audit du 25 novembre et maintenir la matrice après chaque lot fusionné.
- **F6 — Matériel :** aucune preuve sur PC physique ; définir une matrice Intel/AMD/portable et viser d'abord un boot UEFI USB avec framebuffer.
- **F7 — SMP utilisateur :** Ring 3 reste BSP-affine et le shootdown TLB Ring 3 sur AP n'est pas démontré.

## 5. Feuille de route partitionnée

L'ordre ci-dessous reprend la recommandation du rapport (et non une affirmation que les travaux sont déjà réalisés).

| Lot | Périmètre | Livrable de sortie / preuve |
|---|---|---|
| 0 | Hygiène documentaire et CI | Matrice maintenue ; rtc/keyboard intégrés ou retirés après décision ; contrôle CI des modules non déclarés. |
| 1 | Clavier PS/2 + console texte framebuffer | Saisie QEMU sans port série, injection de touches et capture écran de référence. |
| 2 | exec/waitpid/spawn, ELF depuis VFS, errno, cwd | Lancer un binaire stocké sur SYSFS2 et récupérer son code de sortie. |
| 3 | Runtime Rust utilisateur no_std, mmap/brk, clock_gettime | Application externe au noyau avec allocation dynamique. |
| 4 | FAT32 RO puis RW | Lire/écrire sur image FAT32 QEMU et relire après reboot. |
| 5 | PCI générique, AHCI/NVMe, xHCI/HID | Premier boot sur machine physique et matrice matérielle. |
| 6 | virtio-net, ARP, UDP/TCP, DHCP/DNS/sockets | Requête DNS et HTTP sous QEMU. |
| 7 | Compositeur, fenêtres, bureau minimal | Deux fenêtres déplaçables à la souris. |
| 8 | Comptes, permissions, services, mises à jour, installateur, Secure Boot | Installation sur disque et mise à jour atomique avec rollback. |

## 6. Règles de validation pour la suite

1. Ne jamais transformer un statut « Absent » en « Livré » sur la seule base d'un commit ou d'un nom de fonction.
2. « Livré » exige code sur `main`, compilation, tests pertinents et preuve QEMU/CI sur le SHA exact.
3. « Partiel » doit nommer précisément le sous-ensemble livré et le manque restant.
4. « Non vérifié » reste tel quel tant qu'une preuve reproductible n'existe pas.
5. Chaque lot doit être une tranche indépendante, avec périmètre, dépendances, tests hôte, tests QEMU, CI et contre-audit.
6. Pas de merge automatique vers `main` : revue et CI verte requises.
7. Les constats de ce rapport sont un point de départ historique au SHA ci-dessus. La branche de travail doit d'abord revalider chaque constat sur le HEAD actuel avant toute modification fonctionnelle.

## 7. Annexe — contrôles indiqués dans le rapport source

```sh
git clone https://github.com/eemntirey/SYSTEMES.git
cd SYSTEMES
git checkout f2436a7

grep -nE "SYS_[A-Z_]+ *(:|=)" kernel/src/syscall.rs

for f in kernel/src/*.rs; do
  m=$(basename "$f" .rs)
  case "$m" in main|lib) continue;; esac
  grep -rqE "^\s*(pub\([a-z]+\) )?mod $m\b" kernel/src ||
    echo "non compilé: $f"
done

grep -rn framebuffer kernel/src | grep -v lib.rs
grep -c '#\[test\]' kernel/src/rtc.rs
git show --stat a5c89e5
grep -nE "const (MAX_[A-Z_]+|HEAP_SIZE)" kernel/src/*.rs
```
