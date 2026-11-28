# Runtime du bouchon

Schémas **synthétiques**, écrits pour ce projet (cleanroom) : ils ne décrivent
que les quelques messages qu'échangent `orpheus-bouchon` et le client, sous
une forme choisie par nous. Ils ne viennent pas du jeu et **ne sont pas
compatibles avec un vrai serveur ORPHEUS**, qui a besoin du runtime généré
depuis une installation d'Overwatch 1.74 (`python scripts/runtime.py build`).

Le client les lit comme un runtime ORPHEUS :

```sh
promethee --connect 127.0.0.1 --runtime runtime-bouchon
```
