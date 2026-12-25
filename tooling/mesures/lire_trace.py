# SPDX-License-Identifier: MIT
"""Temps moyen par image de chaque étape, d'après une trace Chrome de Bevy.

    python3 lire_trace.py trace.json [autre.json ...]

Ne garde que les 1,2 s qui précèdent la dernière demi-seconde : chargement et
fermeture exclus.
"""

import collections
import json
import sys

LINES = 45


def read(path):
    events = []
    with open(path, encoding="utf-8", errors="replace") as file:
        for line in file:
            line = line.strip().rstrip(",").lstrip("[")
            if line.startswith("{"):
                try:
                    events.append(json.loads(line))
                except json.JSONDecodeError:
                    pass  # dernière ligne coupée
    return [event for event in events if event.get("ph") in ("B", "E")]


def report(path):
    events = read(path)
    if not events:
        sys.exit(f"{path} : aucune mesure")
    end = max(event["ts"] for event in events)
    first, last = end - 1.7e6, end - 0.5e6
    running = collections.defaultdict(list)
    spent = collections.defaultdict(list)
    for event in events:
        stack = running[event["tid"]]
        if event["ph"] == "B":
            name = (event.get("args") or {}).get("name")
            stack.append((f"{event['name']} {name or ''}".strip(), event["ts"]))
        elif stack:
            name, start = stack.pop()
            if first < start < last:
                spent[name].append(event["ts"] - start)
    images = max((len(t) for name, t in spent.items() if name.startswith("update")), default=1)
    print(f"== {path} : {images} images, {1200 / images:.2f} ms par image")
    ranked = sorted(spent.items(), key=lambda item: -sum(item[1]))
    for name, times in ranked[:LINES]:
        print(f"{sum(times) / images / 1000:7.3f} ms  x{len(times) / images:5.1f}  {name[:110]}")


if __name__ == "__main__":
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    for trace in sys.argv[1:]:
        report(trace)
