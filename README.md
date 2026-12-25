# Rusty Checklist Server

Serveur des checklists **Rusty Checklist** : dossiers de checklists Markdown partagés par une
vue web (HTTPS) et pour le client lourd [`rusty_checklist`](https://github.com/rusty-suite/rusty_checklist),
avec comptes, groupes, droits par dossier et démarrage automatique en service.

Programme serveur pur : pas d'éditeur ni de listes ouvertes dans la fenêtre (c'est le rôle du
client). Il n'est pas proposé par l'installateur de la suite : on l'installe sur la machine qui
sert les autres. Programme de la suite **Rusty Suite** (interface commune, 7 langues, mise à
jour vérifiée et signée, portable).

## Fenêtre d'administration

- **Serveur** : dossiers partagés, port, noms, adresses et empreinte du certificat,
  démarrer / arrêter, **mode service**.
- **Comptes** : utilisateurs, groupes, droits par dossier, droits effectifs et leur provenance,
  **sauvegarde chiffrée de la configuration**.

## Mode service

Un bouton installe le serveur comme service du système : il démarre avec la machine, sans
session ouverte (Windows : tâche planifiée au démarrage, compte système ; Linux : unité
systemd). La fenêtre montre son état et permet de le redémarrer ou de le retirer.
Sans fenêtre : `rusty_checklist_server --serve [--data <dossier>]`.

## Sauvegarde de la configuration

Page **Comptes** : export des comptes (empreintes des mots de passe, jamais les mots de passe),
groupes, droits, partages et réglages du serveur dans un fichier `.rcscfg` **chiffré par un mot
de passe** (clé Argon2id, AES-256-GCM ; toute modification du fichier est détectée).
L'import remplace la configuration actuelle et redémarre le serveur pour l'appliquer.

## Serveur

La page **Serveur** partage des dossiers de checklists sur le réseau, par une vue web en HTTPS
et pour le client lourd :

- **Dossiers partagés** : un ou plusieurs dossiers (ou lecteurs entiers), chacun placé où l'on
  veut dans l'arborescence vue par les utilisateurs (« Technique/Audits » → `E:\`), par
  glisser-déposer, avec un aperçu.
- **Modèles et listes partagées** : un fichier est un modèle (l'utiliser en fait une copie
  personnelle, l'original ne change pas) ou une liste partagée (remplie à plusieurs, en direct).
- **Espace personnel** par compte : les copies des modèles utilisés (« Mes listes »).
- **Comptes** (mot de passe Argon2id, 10 caractères au moins) et **groupes** ; **droits par
  dossier**, chacun comprenant les précédents :

  | Droit | Permet |
  |---|---|
  | Lire | voir les modèles et les listes |
  | Utiliser | partir d'un modèle (copie personnelle) |
  | Collaborer | remplir les listes partagées |
  | Créer | créer dossiers, listes et modèles |
  | Modifier les modèles | changer les modèles d'origine, les partager ou en refaire des modèles |
  | Gérer | tout |

  Le dossier le plus précis l'emporte ; un administrateur a tous les droits.
- Vue web : accueil (mes listes, récentes), dossiers et listes en cartes, liste détaillée
  modifiable selon les droits, vue résumé. Connexion reconnue des gestionnaires de mots de passe.
- Adresses : `https://<machine>.local:8445/`, adresses IP du poste et noms de domaine internes
  ou publics (couverts par le certificat).
- Certificat auto-signé créé une fois ; son **empreinte** s'affiche pour la vérifier dans le
  navigateur.
- **Découverte** : le serveur s'annonce sur le réseau local (mDNS, `_rusty-checklist._tcp`) ;
  le client `rusty_checklist` le trouve et s'y connecte.
- Sécurité : jeton anti-CSRF, cookies `Secure` / `HttpOnly` / `SameSite=Strict`, politique de
  contenu stricte (aucun script en ligne), texte toujours échappé, chemins vérifiés (pas de
  sortie du dossier, pas de liens symboliques), blocage après des essais de connexion ratés.

## Assistant de rédaction sur la page web

Le programme Rusty Checklist rédige avec son propre modèle local ; la page web peut aussi
proposer l'assistant, exécuté par le serveur :

- **Droit** « Assistant depuis le web », donné par compte dans l'administration (programme
  ou page web) ; un administrateur l'a toujours.
- **Modèle** (Qwen2.5 1,5B Instruct, ≈ 1,1 Go, vérifié par son empreinte) téléchargé ou
  supprimé par un administrateur ; chargé à la première demande, libéré après 15 minutes
  sans demande.
- **Une rédaction à la fois** sur le serveur : une autre demande reçoit « occupé ».
- La page montre la proposition en différence et ne l'applique que sur accord, par
  l'enregistrement ordinaire de la structure (mêmes droits, refusé si la liste a changé) ;
  « Revenir en arrière » remet la liste d'avant. Les demandes ne sont pas journalisées.

## Reprise depuis Rusty Checklist ≤ 0.13

Le serveur était intégré au programme `rusty_checklist` jusqu'à la version 0.13. Au premier
démarrage, si aucun compte n'existe encore, les comptes, droits, partages, le certificat (les
clients déjà connectés le reconnaissent) et les réglages du serveur sont repris du dossier
`rusty_checklist-data` (même dossier que l'exécutable) ou du dossier de configuration. L'ancien
dossier n'est pas modifié.

## Code

Le modèle des checklists, le Markdown, le protocole et l'écriture sûre des fichiers viennent de
la bibliothèque commune `checklist_core` (dépôt `rusty_checklist`, dossier
`crates/checklist_core`) : client et serveur lisent et écrivent les listes de la même façon.

## Données

Portable : réglages, journal, comptes et certificat dans `rusty_checklist_server-data` à côté
de l'exécutable.

## Licence

GPL-3.0-or-later
