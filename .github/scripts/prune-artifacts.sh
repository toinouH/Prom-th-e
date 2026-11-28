#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
#
# Ne garde que les artefacts des KEEP derniers runs réussis de ci.yml sur main
# (le run courant compris quand CURRENT_RUN est défini), ainsi que ceux de tout
# run plus récent, réussi ou non ; supprime les plus anciens.
#
# Variables : REPO (owner/repo), KEEP (défaut 3), CURRENT_RUN (id du run en
# cours, facultatif), DRY_RUN=1 pour afficher sans supprimer. Requiert `gh`
# authentifié avec le droit actions:write.
set -euo pipefail

keep="${KEEP:-3}"
if [ -n "${CURRENT_RUN:-}" ]; then
  previous=$(( keep - 1 ))
else
  previous=$keep
fi

mapfile -t successes < <(
  gh api "repos/$REPO/actions/workflows/ci.yml/runs?branch=main&status=success&per_page=50" \
    --jq ".workflow_runs[] | select(.id != ${CURRENT_RUN:-0}) | .id"
)

if [ "$previous" -le 0 ] || [ "${#successes[@]}" -lt "$previous" ]; then
  echo "moins de $keep runs réussis : rien à supprimer"
  exit 0
fi

cutoff="${successes[$((previous - 1))]}"
echo "on garde les artefacts des runs >= $cutoff"

gh api --paginate "repos/$REPO/actions/artifacts?per_page=100" \
  --jq ".artifacts[] | select(.expired == false and .workflow_run.id < $cutoff) | \"\(.id) \(.workflow_run.id) \(.name)\"" |
while read -r id run name; do
  if [ "${DRY_RUN:-0}" = "1" ]; then
    echo "supprimerait $name (run $run)"
  else
    gh api -X DELETE "repos/$REPO/actions/artifacts/$id" >/dev/null
    echo "supprimé : $name (run $run)"
  fi
done
