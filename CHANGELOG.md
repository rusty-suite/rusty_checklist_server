# Changelog

Toutes les modifications notables de ce projet sont consignées ici.
Format : [Keep a Changelog](https://keepachangelog.com/fr/1.1.0/), versions [SemVer](https://semver.org/lang/fr/).

## [Non publié]

## [0.2.0] - 2026-12-04

### Ajouté
- **Administration à distance** pour les comptes administrateurs : comptes (création, mot de passe, rôle d'administrateur, suppression avec transmission des listes partagées), groupes (création, renommage, membres, suppression), droits par dossier des comptes et des groupes, nouveaux dossiers. Mêmes opérations dans le client `rusty_checklist` (API `/api/admin`) et dans la nouvelle page web « Administration » (`/admin`, lien dans le menu des administrateurs). Garde-fous : pas de suppression de son propre compte ni de retrait de son rôle, toujours au moins un administrateur.
- La session indique au client si le compte est administrateur.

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
