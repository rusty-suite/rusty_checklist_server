# Changelog

Toutes les modifications notables de ce projet sont consignées ici.
Format : [Keep a Changelog](https://keepachangelog.com/fr/1.1.0/), versions [SemVer](https://semver.org/lang/fr/).

## [Non publié]

### Corrigé
- Le certificat HTTPS du serveur n'est plus recréé quand l'adresse IP de la machine change (DHCP, VPN, carte réseau) : les programmes qui l'avaient mémorisé ne refusent plus la connexion. Seul un changement de nom le recrée, avec la même clé (kit v0.31.0).

### Modifié
- Kit v0.31.0 (actions « Arrêter » et « Démarrer » du mode service).

## [0.20.0] - 2026-12-31

### Ajouté
- Assistant beaucoup plus rapide : moteur llama.cpp (même modèle), sur le processeur ou la carte graphique du serveur (Vulkan : NVIDIA, AMD, Intel).
- Réglage « Calcul de l'IA » du serveur dans l'administration (web et programme) : Automatique (carte dédiée s'il y en a une, sinon le processeur), Processeur seulement, Carte graphique ; cartes détectées et endroit de la dernière rédaction.
- Page web : bouton « Corriger l'orthographe » dans la conversation (proposition à valider, cases cochées gardées).

### Modifié
- Le serveur Windows n'a plus besoin des bibliothèques Visual C++ ; sous Linux, le paquet dépend de libvulkan1 (installée automatiquement).

## [0.19.2] - 2026-12-30

### Ajouté
- Envoi d'images par morceaux (`/api/image/part`) : reprise après une coupure, abandon (partie reçue effacée), image vérifiée (taille, format, empreinte) avant d'être rangée ; envois abandonnés supprimés au nettoyage après 24 h. Utilisé par le programme et par la page web.
- Page web : progression et « Annuler » pendant l'envoi d'images ; un fichier illisible est signalé sans arrêter les autres.

## [0.19.1] - 2026-12-30

### Corrigé
- Page web : ajouter une image à un champ d'un modèle que l'on utilise (droit « Utiliser ») était refusé et le champ restait vide ; l'image est maintenant gardée dans son espace et suit sa checklist de travail.
- Les images d'un modèle sont copiées avec lui dans la checklist de travail (elles étaient introuvables dans la copie).
- Une image refusée est signalée sur la page au lieu d'être ignorée.

## [0.19.0] - 2026-12-25

### Ajouté
- Assistant de rédaction sur la page d'une liste, exécuté par le serveur : conversation, propositions en différence appliquées seulement sur accord, « Revenir en arrière ».
- Droit « Assistant depuis le web » par compte (administration web, programme et fenêtre du serveur) ; un administrateur l'a toujours.
- Modèle de l'assistant téléchargé ou supprimé par un administrateur ; une rédaction à la fois, modèle libéré après 15 minutes sans demande.

## [0.18.0] - 2026-12-24

### Ajouté
- Profils d'écriture de l'assistant rangés dans le compte : privés (aucun autre compte, administrateur compris, n'y accède), lus et modifiés par le programme (liste, lecture, enregistrement, renommage, suppression).
- Page web « Mes profils d'écriture » : créer, modifier, renommer et supprimer ses profils.
- Mention de l'assistant de rédaction sur les listes modifiables : il fonctionne dans le programme (modèle local).

### Modifié
- Bibliothèque commune mise à jour (règles des noms de profils).

## [0.17.0] - 2026-12-24

### Ajouté
- Images jointes aux listes : rangées dans le dossier caché `.images` à côté des listes (un fichier par contenu), envoyées par le programme ou la page web (PNG, JPEG, GIF, WebP ; SVG refusé ; 10 Mo au plus) et servies avec les droits de la liste.
- Page web : galeries d'images et champ « images à joindre » (choisir ou déposer une ou plusieurs images, retirer), masqués à l'impression s'ils sont marqués `<!-- noprint -->`.
- Nettoyage des images qu'aucune liste n'utilise plus : bouton dans l'administration et automatiquement chaque nuit.

### Modifié
- Bibliothèque commune mise à jour (format des images, lecture des nouveaux types de champ).

## [0.16.1] - 2026-12-14

### Modifié
- Windows : le marqueur de dossier est caché par l'API (`SetFileAttributesW`) au lieu de lancer `attrib` ; plus aucun outil système lancé.
- Kit Rusty Suite v0.26.0.

## [0.16.0] - 2026-12-10

### Ajouté
- **Dossiers cachés** : des dossiers de l'arborescence peuvent être cachés, ils ne sont alors jamais montrés ni ouverts (web et programme). Le dossier des espaces des comptes et les données du serveur sont toujours cachés, même s'ils se trouvent dans un dossier partagé.
- **Maintenance** :
  - « Vider le cache » : le serveur en marche relit partages et profils et oublie les espaces ouverts ;
  - « Réparer les profils » : recrée un fichier de profils, un espace ou un index illisible ou manquant, répare les liens corrompus (modèle ou liste partagée introuvable) et renomme les fichiers mal nommés. Un fichier endommagé est toujours mis de côté, jamais effacé.
- Les listes de l'espace d'un compte portent le nom choisi dans leur nom de fichier (`c-<identifiant>-<nom>.md`) ; un renommage renomme aussi le fichier, et une adresse déjà ouverte reste valable (la liste est retrouvée par son identifiant).

### Corrigé
- Un modèle s'affiche de nouveau lui-même ; écrire dedans crée une nouvelle copie (même si l'on a déjà des listes de ce modèle), où va la suite. La version 0.15.0 l'avait rendu en lecture seule.
- Explorateurs web et programme : un modèle mène toujours au modèle, jamais à une de ses listes (un index de copies corrompu pouvait ouvrir une liste à sa place).

## [0.15.0] - 2026-12-10

### Ajouté
- Réglage « Espaces des comptes » : choix du dossier où le serveur range l'espace personnel de chaque compte (sous-dossiers `u_<compte>`). Changer de dossier y déplace les espaces existants, sans jamais les mélanger avec un dossier déjà rempli. Par défaut : `server/personal` dans le dossier de données.

### Corrigé
- Modèle et liste strictement séparés sur la page web : un modèle est en lecture seule, « Nouvelle liste » crée la liste à remplir. Cocher une case sur un modèle ne crée plus de liste et est refusé par le serveur (aussi pour le programme).

## [0.14.0] - 2026-12-10

### Ajouté
- **Imprimantes partagées** : dans la page Serveur, choisir les imprimantes de ce poste que les comptes connectés peuvent utiliser depuis le programme Rusty Checklist (v0.26) ; papier et orientation du document gardés ; chaque impression est notée dans le journal d'activité.
- **Standard de compatibilité Rusty Suite** : `GET /api/info` (version, protocole, capacités) ; une fonction inconnue répond par une erreur standard, pour que le programme dise s'il faut mettre à jour le serveur ou le programme.

### Modifié
- **Avancement** : les choix `( )` ne comptent plus par défaut (marques `<!-- count -->` / `<!-- nocount -->`) ; éditeur web : bouton « Compté » et aide.
- Recherche web : un modèle trouvé s'affiche lui-même (comme la navigation).
- Export Markdown web : nom = premier titre de la liste, sans caractères refusés par Windows.

## [0.13.1] - 2026-12-10

### Corrigé
- Une case changée sur un modèle ouvert crée une **nouvelle liste** au lieu d'écrire dans une des listes existantes de ce modèle (programme Rusty Checklist v0.25.1).

## [0.13.0] - 2026-12-09

### Ajouté
- Page web, **parité avec le programme** : sur un modèle, « Mes listes de ce modèle » et « Nouvelle liste » (une par client) ; sur sa liste, « Modifier la structure » et « Marquer comme terminée » / « Rouvrir » ; « Listes terminées » à part à l'accueil et dans Mes listes ; mots de passe générés selon les réglages du champ (comme le programme Rusty Checklist v0.25).

### Modifié
- Page web : ouvrir un modèle montre toujours le modèle (plus de renvoi automatique vers sa liste).
- Aide de l'éditeur : champs date et mot de passe, réglage des sections.

## [0.12.0] - 2026-12-09

### Ajouté
- Pour le programme Rusty Checklist v0.24 : **plusieurs listes par modèle** (une par client…) ; **mes listes en cours d'un modèle** (`/api/copies`) ; listes **terminées** (`/api/finish`), rangées à part dans « Mes listes ». La page web garde une liste par modèle.

### Modifié
- Navigation du programme : un modèle reste **le modèle** (avec le nombre de listes en cours) au lieu d'être remplacé par sa liste.

## [0.11.0] - 2026-12-09

### Ajouté
- **Démarrer avec l'ordinateur** (Paramètres) : le serveur tourne en service (Windows : tâche au démarrage ; Linux : systemd), même sans session ouverte. **Activé par défaut** : au premier lancement du programme installé, le service est installé une fois (la demande de droits d'administration s'affiche ; refusée, le réglage reste désactivé et se change dans les Paramètres).
- **Mises à jour en service** : le serveur sans fenêtre vérifie les mises à jour une minute après le démarrage puis toutes les 6 heures, les installe (empreinte et signature vérifiées) et redémarre sur la nouvelle version (réglage « Rechercher les mises à jour »).

### Modifié
- Une mise à jour trouvée au démarrage ouvre sa fenêtre (le badge seul passait inaperçu).
- Kit Rusty Suite v0.22.0.

## [0.10.0] - 2026-12-09

### Ajouté
- Le propriétaire d'une liste de « Mes listes » (non partagée) peut en **changer la structure** depuis le programme Rusty Checklist v0.22 (type des lignes, textes), avec la même protection contre les modifications simultanées que les modèles. Jamais une liste partagée.

## [0.9.0] - 2026-12-09

### Ajouté
- **Ouverture depuis le programme sans reconnexion** : ticket à usage unique valable une minute (`/api/web_ticket`, `/sso`), utilisé par Rusty Checklist v0.21.
- Page web d'une liste : **champ Date** avec calendrier (sélecteur du navigateur, `jj.mm.aaaa`) et **champ Mot de passe** (masqué hors saisie, « Générer », « Copier » ; verrouillé : lecture seule), comme dans le programme Rusty Checklist v0.21.

### Modifié
- Lignes faites d'un seul commentaire HTML (réglage `<!-- keep-sections -->`…) : non affichées.
- Bibliothèque commune `checklist_core` à jour (types de champ, réglage des sections).

### Corrigé
- **Connexion et adresses** : une page demandée sans être connecté (lien vers une liste) ramène à cette page après la connexion, double authentification comprise, au lieu de l'accueil ; le cookie de session passe en `SameSite=Lax`, un lien venu d'un e-mail, d'un autre site ou du programme ne fait plus paraître déconnecté (les modifications restent protégées par le jeton anti-CSRF).

## [0.8.0] - 2026-12-06

### Ajouté
- API : date de modification de chaque élément et droit « Modifier les modèles » d'une liste (champs facultatifs : les clients plus anciens les ignorent), utilisés par le client v0.19 (colonne Modifié, « Éditer le modèle »).

### Modifié
- **Vue web en explorateur**, comme le client : colonne d'accès rapide (Accueil, Mes listes, Rechercher) et des dossiers du serveur, puis tableau nom, nature, progression et date ; badges Modèle, Ma copie, Partagée ; pour un modèle, « Utiliser » (crée sa copie, l'original ne change pas) et « Éditer » avec le droit ; un clic sur la rangée ouvre la liste, clic droit pour ses actions.

## [0.7.0] - 2026-12-06

### Modifié
- Mon compte : l'image de profil s'affiche en grand, se change par **glisser-déposer** ou par un bouton de la charte (la zone change d'aspect quand un fichier est glissé dessus) et se met à jour aussitôt, sans recharger la page. Cloche : panneau et menu « Tout marquer comme lu » n'apparaissent plus l'un sur l'autre (kit v0.15.1).

### Ajouté
- Page de connexion : nom et version du serveur qui répond.

### Corrigé
- **Connexion refusée sur la machine du serveur avec son nom** (correcte avec l'adresse IP) : le port d'écoute était ouvert en arrière-plan ; s'il était déjà pris par un autre programme (par exemple un ancien Rusty Checklist), la fenêtre affichait quand même « en marche » et les connexions arrivaient sur l'autre programme. Les ports sont maintenant ouverts avant (erreur claire « port déjà utilisé »), en IPv4 **et en IPv6** (le nom de la machine est souvent traduit en IPv6 sur elle-même).

## [0.6.0] - 2026-12-06

### Ajouté
- **Journal d'activité** (page Serveur) : qui a fait quoi, et quand — connexions et refus, double authentification, déconnexions, modifications, créations, suppressions, partages, administration, changements de compte —, un fichier par jour. **Durée de conservation** réglable (365 jours par défaut, les jours plus anciens sont supprimés), **export compressé (.zip)** automatique tous les X jours dans un dossier choisi, ou à la demande. Réglages relus chaque heure : ils s'appliquent aussi au mode service, sans redémarrage.

### Corrigé
- Fenêtre du serveur, page Comptes : changement de mot de passe vérifiable. La longueur minimale est indiquée dans le champ, un message reste affiché (mot de passe changé et enregistré, ou cause de l'échec), et le fichier des comptes est relu pour confirmer que le serveur utilisera le nouveau mot de passe.

## [0.5.1] - 2026-12-06

### Ajouté
- Page Serveur : bouton **« Ouvrir dans le navigateur »** (serveur de la fenêtre ou mode service).

### Corrigé
- Dossier des données du serveur créé avant d'enregistrer les dossiers suivis (avertissement « chemin introuvable » d'un serveur neuf).
- **Personne ne pouvait se connecter après la réouverture de la fenêtre** : le serveur ne démarrait que si le réglage « Démarrer à l'ouverture » (désactivé par défaut) était coché. Il démarre maintenant toujours à l'ouverture (sauf si le mode service le fait déjà tourner) ; serveur arrêté : avertissement clair.

## [0.5.0] - 2026-12-05

### Modifié
- Kit Rusty Suite v0.15.0 (espace compte, double authentification, notifications).

### Ajouté
- **Cloche de notifications** dans l'en-tête : pastille rouge des non lues, petite animation de 5 s à l'arrivée, liste, « Tout marquer comme lu », rouage des réglages, menu du clic droit. Notifications : une liste est partagée avec vous, un administrateur change vos droits, votre groupe, votre rôle, votre mot de passe ou le nom de votre compte.
- **Espace compte** (page « Mon compte », lien avec l'image de profil dans l'en-tête) : image de profil, adresse e-mail, changement du mot de passe (l'actuel est demandé), **double authentification** par code temporaire (code QR à scanner avec Aegis, Google ou Microsoft Authenticator…, puis code demandé à chaque connexion après le mot de passe ; un code ne sert qu'une fois), réglages des notifications par type.

## [0.4.0] - 2026-12-05

### Ajouté
- Le client sait où l'on peut créer (« Enregistrer ici ») et reçoit le chemin de la checklist qu'il vient d'enregistrer sur le serveur.
- **Droit « Masqué »** : le dossier et tout son contenu deviennent invisibles pour le compte ou le groupe, même si un autre droit (groupe, dossier parent) y donne accès ; l'emporte sur tous les autres droits (sauf administrateur). Disponible dans la fenêtre du serveur, la page web Administration et le client.
- **Accès direct** : une personne ne voit que les dossiers où elle a un droit, présentés en premier niveau (« ACME » plutôt que « Clients › ACME ») ; les dossiers parents ne sont plus montrés ni ouverts, le fil d'Ariane commence à son dossier (vue web et client).

## [0.3.1] - 2026-12-04

### Modifié
- Kit Rusty Suite v0.14.0 : la mise à jour automatique sous Linux installe le paquet .deb publié (le binaire brut n'est plus publié).

### Corrigé
- Lignes à choix écrites en oui / non (`(Oui)`, `(Non)`, `(x)`, `(Yes)`, `(Ja)`…) : cases à choix cochables (OK / Pas OK / vide) dans la vue web et pour le client, au lieu de texte.

## [0.3.0] - 2026-12-04

### Corrigé
- **Connexion refusée en mode service** pour un compte créé (ou un mot de passe changé) dans la fenêtre du serveur : le service ne relisait les comptes qu'à son démarrage. Les comptes sont maintenant relus dès que le fichier change (service et fenêtre, dans les deux sens).

### Ajouté
- **Renommer un compte** (fenêtre du serveur, page web Administration, client) : droits, groupes, listes partagées et espace personnel suivent.
- Aucun compte : la page Serveur l'indique et propose de **reprendre les données de l'ancien Rusty Checklist** depuis un dossier choisi (quand la reprise automatique ne le trouve pas, par exemple sous Linux) ; la page de connexion web l'explique aussi.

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
