# stu-dump

Écrit en JSON la logique d'un héros : sa fiche, ses capacités, ses entités et les graphes (« statescripts ») qui les pilotent. `promethee-import --logic <sortie>` y lit les réglages (distances, durées, charges…) ; le client ne charge pas ces fichiers.

- **Lecture seule.** Le dossier du jeu n'est jamais modifié, et la sortie ne peut pas y être placée. Rien n'est lancé ni injecté.
- **Hors ligne.** Rien n'est téléchargé.
- **Ni code d'archive, ni déchiffrement, ni clé.** C'est la bibliothèque du DataTool du joueur ([OWLib](https://github.com/overtools/OWLib), MIT) qui lit l'installation. Une fiche protégée reste illisible, et `index.tsv` le dit.
- **La sortie reste chez le joueur** : c'est du contenu du jeu, jamais dans le dépôt.

```powershell
# Compiler (SDK .NET 10) avec le DataTool installé
dotnet build tooling/stu-dump -c Release -p:DataToolDir=<dossier de DataTool.dll> -o target/stu-dump
# Lire (runtime .NET 10) ; le nom du héros est dans la langue du jeu
dotnet target/stu-dump/stu-dump.dll <dossier de DataTool.dll> "C:\Program Files (x86)\Overwatch" Tracer <sortie> [apparence]
```

À la place du héros :

- `0x…` : un héros par son identifiant (plusieurs robots ont le même nom) ;
- `carte:<nom ou numéro>` : les entités posées sur une carte, avec leur place et leurs réglages, un fichier par variante ;
- `famille:<numéro>` : toutes les fiches d'une famille (`0C5` : les modes de jeu), et dans `index.tsv` celles qui ne s'ouvrent pas.
- `cite:<familles>:<identifiants>` : les fiches de ces familles qui citent l'un des identifiants, par exemple `cite:01B,003:1BF9.01C` ; `index.tsv` dit laquelle cite quoi.

Une apparence remplace des effets, des sons et des modèles : son nom, dans la langue du jeu, ou `0x0B28000000000050` pour le mode « Overwatch Classic ».

Essayé avec DataTool 2.26.0.0-1155 et le jeu 2.26.0.1.

## Sortie

Un fichier par fiche, et `index.tsv` qui donne le type de chacune (et le nom des capacités). Dans une fiche, `$type` est le type connu de DataTool, `$id` numérote les objets et `$ref` renvoie à un objet déjà écrit. Un champ sans nom connu garde son code (`m_6A79BD98`). Les nombres de 64 bits sont écrits en texte (`0x…`), les autres fiches par leur identifiant (`0000000000F1.00C`), suivi du texte quand c'en est un (`.07C`).

`<id>.00C.json` est la fiche que porte un modèle, sans ses maillages : points d'attache et formes des zones touchables.

Les effets visuels que citent les graphes suivent aussi, avec ce qu'il faut pour les montrer :

- `<id>.00D.json` : l'effet, en blocs emboîtés (`tag`, données en hexadécimal, `blocks`) ; `promethee-import` en lit les rubans et les particules (`src/fx.rs`) ;
- `<id>.008.json` : un matériau, ses textures et leur rôle ;
- `<id>.004.dds` : une texture.

Et ce qu'il faut pour les entendre, lu par `src/sounds.rs` et `src/wwise.rs` :

- `<id>.006.json` et `<id>.08F.json` : une animation (durée, effet) et son effet ; `<id>.04A.json` : l'effet d'un contact (`.049`) ;
- `<id>.02C.json` : un son, ses enregistrements et sa banque ;
- `<id>.043.bnk` : la banque Wwise, telle quelle ;
- `<id>.03F.ogg` : un enregistrement, converti par DataTool.

Dans `index.tsv`, une fiche « absente » est citée par une autre mais n'est pas dans la liste des fichiers du jeu ; une fiche « chiffrée » ou « refusée » est protégée, et l'outil s'arrête là.

L'outil suit les graphes cités par le héros, ses entités et leurs sous-graphes, les statistiques (`.130`) où sont les valeurs chiffrées, et les tables d'animations de ses entités (`.021` et leurs arbres `.020`). Il ne suit pas les entités que créent les graphes : elles mèneraient aux autres héros et aux modes de jeu.

Idée de départ : `stu_xml` d'[ORPHEUS](https://github.com/leafall903/ORPHEUS) (MIT).
