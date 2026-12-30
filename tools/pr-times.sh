#!/bin/bash
# pr-times.sh BRANCH: seconds of each job of the newest runs of a branch
G=gh; N=jim-wyatt/m17-pluto; sha=$($G api "repos/$N/commits/$1" -q .sha 2>/dev/null)
$G run list -R $N --commit "$sha" --json databaseId -q '.[].databaseId' 2>/dev/null | while read -r i; do $G api "repos/$N/actions/runs/$i/jobs" -q '.jobs[]|[.name,.conclusion//.status,.created_at,.started_at,.completed_at//""]|@tsv' 2>/dev/null; done | python3 -c "
import sys
from datetime import datetime as D
p=lambda s:D.strptime(s,'%Y-%m-%dT%H:%M:%SZ'); a=[];b=[]
for l in sys.stdin:
    n,c,q,s,e=(l.rstrip('\n').split('\t')+[''])[:5]; a.append(p(q))
    if e: b.append(p(e))
    print(f'{n:46} {c:10}', int((p(e)-p(s)).total_seconds()) if e else '...')
print('from first start to last end:',int((max(b)-min(a)).total_seconds()) if b else '')"
