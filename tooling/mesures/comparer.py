# SPDX-License-Identifier: MIT
"""Compare les captures de deux dossiers, image par image (demande Pillow).

    python3 comparer.py avant/ apres/ [planche.png]

Affiche la part de pixels nettement différents, la pire vue d'abord. Avec un
troisième argument, enregistre les trois pires vues côte à côte : toujours les
regarder, deux dossiers d'images vides sont identiques aussi.
"""

import sys
from pathlib import Path

from PIL import Image, ImageChops

THRESHOLD = 20


def difference(a, b):
    histogram = ImageChops.difference(a, b).convert("L").histogram()
    return 100 * sum(histogram[THRESHOLD + 1 :]) / (a.width * a.height)


def main(before, after, sheet=None):
    before, after = Path(before), Path(after)
    names = {path.name for path in before.glob("*.png")}
    others = {path.name for path in after.glob("*.png")}
    for name in sorted(names ^ others):
        print(f"{name} : présente dans un seul dossier")
    ranked = []
    for name in sorted(names & others):
        a, b = (Image.open(folder / name).convert("RGB") for folder in (before, after))
        if a.size != b.size:
            print(f"{name} : tailles différentes")
        else:
            ranked.append((difference(a, b), name))
    if not ranked:
        sys.exit("aucune image à comparer")
    ranked.sort(reverse=True)
    for share, name in ranked:
        print(f"{share:7.3f} %  {name}")
    if sheet:
        page = Image.new("RGB", (1600, 450 * min(3, len(ranked))))
        for row, (_, name) in enumerate(ranked[:3]):
            for column, folder in enumerate((before, after)):
                image = Image.open(folder / name).convert("RGB")
                image.thumbnail((800, 450))
                page.paste(image, (800 * column, 450 * row))
        page.save(sheet)


if __name__ == "__main__":
    if len(sys.argv) not in (3, 4):
        sys.exit(__doc__)
    main(*sys.argv[1:])
