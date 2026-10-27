"""Post-hoc diagnostics; original benchmark grades and labels are unchanged."""
import argparse
import hashlib
import json
from pathlib import Path
import statistics
import sys
import tarfile

# The script is retained beside the verification receipt.
# Resolve the published grader from that receipt's repository.
for parent in Path(__file__).resolve().parents:
    harness = parent / 'experiments' / 'memory-retrieval'
    if (harness / 'corpus.py').is_file():
        sys.path.insert(0, str(harness))
        break
else:
    # Explicit override also supports running this script from an external cache.
    import os
    sys.path.insert(0, os.environ['HEARTH_MEMORY_HARNESS'])
from corpus import grade, load


def read_rows(path):
    if path.is_dir():
        return [json.loads(p.read_text()) for p in sorted(path.glob('case-*.json'))]
    with tarfile.open(path, 'r:gz') as archive:
        return [json.load(archive.extractfile(member)) for member in archive.getmembers()
                if '/case-' in member.name and member.name.endswith('.json')]


def analyze(rows, corpus):
    questions={(h['id'], q['id']):q for h in corpus['histories'] for q in h['questions']}
    result={}
    for arm in ('optchat','raw','hybrid'):
        selected=[row for row in rows if row['arm']==arm]
        fact=strict=grounded=formatted=0
        cited=0.0
        details=[]
        for row in selected:
            q=questions[row['history'], row['question']]
            score={'answer_correct':False,'grounded_correct':False,'citation_recall':0.0,'format_valid':False}
            if row['status']=='ok': score=grade(row.get('reply'),q)
            strict+=score['answer_correct'];grounded+=score['grounded_correct']
            formatted+=score['format_valid'];cited+=score['citation_recall']
            candidate=row.get('reply')
            if not isinstance(candidate,dict): candidate={'answer':row.get('raw_reply',''),'sources':[]}
            factual=row['status']=='ok' and grade(candidate,q)['answer_correct']
            fact+=factual
            details.append({'history':row['history'],'question':row['question'],'category':row.get('category'),
                            'status':row['status'],'strict_answer_correct':score['answer_correct'],
                            'exact_answer_text_correct':factual,'strict_gold_citation_match':score['grounded_correct'],
                            'raw_reply':row.get('raw_reply'),'tools':row.get('tools')})
        n=len(selected)
        good=[row for row in selected if row['status']=='ok']
        result[arm]={'cases':n,'completed':len(good),'strict_json_answer_correct':strict,
                     'exact_answer_text_correct':fact,'strict_gold_citation_match':grounded,
                     'format_valid':formatted,'mean_citation_recall':cited/n if n else None,
                     'median_query_seconds':statistics.median(row['online_seconds'] for row in good) if good else None,
                     'mean_setup_inclusive_seconds':statistics.mean(row['setup_inclusive_seconds'] for row in selected) if selected else None,
                     'details':details}
    return result


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--fixtures',required=True,type=Path)
    parser.add_argument('--input',required=True,type=Path)
    parser.add_argument('--output',required=True,type=Path)
    args=parser.parse_args()
    result={'kind':'post_hoc_diagnostic','fixture_file_sha256':hashlib.sha256(args.fixtures.read_bytes()).hexdigest(),
            'definition':'Original JSON/citation rubric remains primary. Exact answer text additionally accepts a bare whole-answer string using the same frozen exact-answer labels; no substring or semantic-judge credit.',
            'arms':analyze(read_rows(args.input),load(args.fixtures))}
    args.output.write_text(json.dumps(result,indent=2)+'\n')
    print(json.dumps({arm:{k:v for k,v in item.items() if k!='details'} for arm,item in result['arms'].items()},indent=2))


if __name__=='__main__': main()
