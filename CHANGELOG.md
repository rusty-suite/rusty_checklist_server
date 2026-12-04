# Changelog

Toutes les modifications notables de ce projet sont consignées ici.
Format : [Keep a Changelog](https://keepachangelog.com/fr/1.1.0/), versions [SemVer](https://semver.org/lang/fr/).

## [Non publié]

## [0.1.0] - 2026-12-04

### Ajouté
- Programme serveur séparé du client `rusty_checklist` (jusqu'ici intégré à ce dernier,
  version 0.13) : vue web HTTPS, dossiers partagés, comptes, groupes, droits par dossier,
  historique, découverte sur le réseau local.
- Fenêtre d'administration réduite au serveur : pages Serveur et Comptes.
- Mode service : démarrage automatique avec la machine, état, redémarrage, retrait.
- Sauvegarde de la configuration (comptes, empreintes des mots de passe, groupes, droits,
  partages, réglages) dans un fichier chiffré par un mot de passe (Argon2id, AES-256-GCM),
  et import.
- Reprise automatique des données du serveur de `rusty_checklist` ≤ 0.13 au premier démarrage
  (certificat compris : les clients déjà connectés le reconnaissent).
