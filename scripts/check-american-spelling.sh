#!/usr/bin/env bash
# Fails if common British spellings appear in tracked source/docs.
# The project uses American English (color, behavior, canceled, -ize, ...).
# Vendored, generated and lock files are excluded. `aria-labelledby` is a
# standard HTML attribute and is allowed.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

pattern='\b[A-Za-z]*('
pattern+='colour|behaviour|favour|honour|labour|neighbour|armour|flavour|humour|rumour|vapour|harbour|endeavour'
pattern+='|centre|metre|litre|fibre|theatre|calibre|sabre'
pattern+='|cancelled|cancelling|travelled|travelling|traveller|modelled|modelling|labelled|labelling|signalled|signalling|levelled|levelling|fuelled|fuelling|marvellous|counsellor|jewellery'
pattern+='|grey|defence|offence|licence|whilst|amongst|learnt|spelt|judgement|catalogue|programme|aeroplane|tyre|cheque|aluminium|artefact|sceptic|mould|plough'
pattern+='|analyse|analysed|analysing|paralyse|catalyse'
pattern+='|(organ|initial|serial|deserial|normal|optim|recogn|real|minim|maxim|summar|categor|priorit|visual|random|synchron|author|custom|final|util|apolog|memor|standard|special|material|parametr|token|stabil|penal|capital|central|emphas|general|local|modern|neutral|personal|sanit|character|critic|digit|symbol|global|rational|harmon|legal|equal)is(e|es|ed|ing|ation|ations|er|ers)'
pattern+=')[A-Za-z]*\b'

if git grep -n -I -i -E "$pattern" -- . \
    ':!frontend/vendor' ':!frontend/src/lib/pkg' ':!**/node_modules' \
    ':!*.lock' ':!*lock.yaml' ':!*.svg' ':!scripts/check-american-spelling.sh' \
  | grep -v -i 'aria-labelledby'; then
  echo
  echo "British spellings found above; please use American English." >&2
  exit 1
fi
echo "No British spellings found."
