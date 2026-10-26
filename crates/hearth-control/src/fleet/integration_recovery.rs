//! Retained evidence authorizes observation only, never publication or checks.
use super::*;
use serde_json::{Value, json};

impl<E: IntegrationExecutor> Integrator<E> {
    /// Validate the durable proof and observe the exact canonical ref. This does
    /// not reconstruct a publishable Candidate or a VerifiedCandidate from JSON.
    pub async fn observe_recorded(
        &self,
        proposal: &Proposal,
        receipt: &ArtifactReceipt,
        evidence: &Value,
    ) -> Result<Publication> {
        validate_proposal(proposal)?;
        self.check_receipt(proposal, receipt)?;
        let invalid = || Error::Conflict("retained verification evidence is inconsistent".into());
        if evidence.as_object().map(|o| o.len()) != Some(6)
            || evidence["status"].as_i64() != Some(0)
        {
            return Err(invalid());
        }
        let recorded = &evidence["candidate"];
        let parent = field(recorded, "parent")?;
        let commit = field(recorded, "commit")?;
        let tree = field(recorded, "tree")?;
        for value in [&parent, &commit, &tree] {
            oid(value)?;
        }
        let verification = field(evidence, "verification_sha256")?;
        let log_sha256 = field(evidence, "log_sha256")?;
        digest(&verification)?;
        digest(&log_sha256)?;
        let dir = self.artifact_dir(proposal);
        let workdir = format!("{dir}/candidate-{parent}");
        let log = format!("{dir}/verification-{commit}-{verification}.log");
        let intent_path = format!("{dir}/publication-{commit}.json");
        for path in [&dir, &workdir, &log, &intent_path] {
            absolute(path)?;
        }
        let candidate = json!({
            "proposal": proposal, "parent": parent, "commit": commit, "tree": tree,
            "workdir": workdir, "artifact_dir": dir,
            "manifest_sha256": receipt.manifest_sha256, "bundle_sha256": receipt.bundle_sha256,
        });
        if recorded != &candidate
            || evidence["log_path"].as_str() != Some(log.as_str())
            || evidence["intent_path"].as_str() != Some(intent_path.as_str())
        {
            return Err(invalid());
        }
        let verified = json!({
            "candidate": candidate, "verification_sha256": verification,
            "log_sha256": log_sha256, "log_path": log,
        });
        let intent = json!({
            "task": proposal.task, "attempt": proposal.attempt, "epoch": proposal.epoch,
            "manifest_sha256": receipt.manifest_sha256, "bundle_sha256": receipt.bundle_sha256,
            "repository": self.target.repository, "target_ref": self.target.target_ref,
            "parent": parent, "candidate": commit, "tree": tree,
            "verification_sha256": verification, "log_sha256": log_sha256,
        });
        let records = json!({
            "receipt": receipt, "candidate": candidate, "verified": verified,
            "intent": intent, "intent_path": intent_path,
        });
        let script = format!(
            "{}\nREPO={}\nREF={}\n{}\nexec 9>\"$common/hearth-fleet-publication.lock\"\nflock -x -w 30 9\npython3 -I - \"$view\" \"$REPO\" \"$REF\" {} <<'HEARTH_RETAINED_PROOF'\n{}\nHEARTH_RETAINED_PROOF\n",
            scripts::ENVIRONMENT,
            quote(&self.target.repository),
            quote(&self.target.target_ref),
            scripts::VIEW,
            quote(&records.to_string()),
            OBSERVE,
        );
        let out = self
            .run(&script, GIT_TIMEOUT, "retained publication observation")
            .await?;
        let fields: Vec<_> = out.split_whitespace().collect();
        if fields.len() != 2 {
            return Err(invalid());
        }
        oid(fields[1])?;
        let state = match fields[0] {
            "already_published" if fields[1] == commit => PublicationState::AlreadyPublished,
            "not_published" if fields[1] == parent => PublicationState::NotPublished,
            "target_moved" if fields[1] != commit && fields[1] != parent => {
                PublicationState::TargetMoved
            }
            _ => return Err(invalid()),
        };
        Ok(Publication {
            state,
            expected_parent: parent,
            candidate: commit,
            observed_target: fields[1].into(),
            intent_path,
        })
    }
}

fn field(value: &Value, name: &str) -> Result<String> {
    value[name].as_str().map(str::to_owned).ok_or_else(|| {
        Error::Conflict("retained verification evidence has an invalid field".into())
    })
}

// Only the private scratch Git metadata is writable. Every retained file is
// opened through non-symlink directories, read-only, and checked independently.
// There is deliberately no shell, verification command, ref write or merge here.
const OBSERVE: &str = r#"
import hashlib, json, os, stat, subprocess, sys
view, repo, ref, raw = sys.argv[1:]
proof = json.loads(raw)
c = proof['candidate']
p = c['proposal']
r = proof['receipt']
v = proof['verified']
limit = 1048576

def require(ok):
    if not ok:
        raise ValueError('retained proof failed validation')

def opened(path):
    require(path.startswith('/') and all(x not in ('.', '..') for x in path.split('/')))
    parts = [x for x in path.split('/') if x]
    directory = os.open('/', os.O_RDONLY | os.O_DIRECTORY)
    try:
        for part in parts[:-1]:
            child = os.open(part, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=directory)
            os.close(directory)
            directory = child
        fd = os.open(parts[-1], os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=directory)
        try:
            require(stat.S_ISREG(os.fstat(fd).st_mode))
        except BaseException:
            os.close(fd)
            raise
        return os.fdopen(fd, 'rb')
    finally:
        os.close(directory)

def read_small(path, bound=limit):
    with opened(path) as f:
        data = f.read(bound + 1)
        require(len(data) <= bound)
        return data

def unique(pairs):
    result = {}
    for key, value in pairs:
        require(key not in result)
        result[key] = value
    return result

def canonical(value):
    return json.dumps(value, sort_keys=True, separators=(',', ':'), ensure_ascii=True, allow_nan=False)

def record(path, expected):
    actual = json.loads(read_small(path), object_pairs_hook=unique)
    require(canonical(actual) == canonical(expected))

def hashed(f, expected, expected_bytes=None, bound=None):
    h, size = hashlib.sha256(), 0
    while True:
        chunk = f.read(1048576)
        if not chunk:
            break
        size += len(chunk)
        require(bound is None or size <= bound)
        require(expected_bytes is None or size <= expected_bytes)
        h.update(chunk)
    require(h.hexdigest() == expected)
    require(expected_bytes is None or size == expected_bytes)

def git(*args, pass_fds=()):
    command = ['git', '--no-replace-objects', '--git-dir='+view, '--work-tree='+repo,
        '-c', 'core.bare=false', '-c', 'core.fsmonitor=false', '-c', 'core.hooksPath=/dev/null',
        '-c', 'core.attributesFile=/dev/null', *args]
    process = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, pass_fds=pass_fds)
    try:
        output = process.stdout.read(limit + 1)
        if len(output) > limit:
            process.kill()
            raise ValueError('Git evidence exceeded bound')
        require(process.wait() == 0)
        return output
    finally:
        if process.poll() is None:
            process.kill()
        process.wait()
        process.stdout.close()

record(r['receipt_path'], r)
record(c['artifact_dir']+'/candidate-'+c['parent']+'.json', c)
record(c['artifact_dir']+'/verified-'+c['commit']+'-'+v['verification_sha256']+'.json', v)
try:
    record(proof['intent_path'], proof['intent'])
    has_intent = True
except FileNotFoundError:
    has_intent = False
with opened(v['log_path']) as log:
    hashed(log, v['log_sha256'], bound=8388608)
require(read_small(v['log_path']+'.sha256', 65) == (v['log_sha256']+'\n').encode())
with opened(r['bundle_path']) as bundle:
    hashed(bundle, r['bundle_sha256'], expected_bytes=r['bundle_bytes'])
    bundle.seek(0)
    bundle_path = '/proc/self/fd/'+str(bundle.fileno())
    git('bundle', 'verify', bundle_path, pass_fds=(bundle.fileno(),))
    heads = git('bundle', 'list-heads', bundle_path, pass_fds=(bundle.fileno(),))
    require(any(line.split()[0] == p['head'].encode() for line in heads.splitlines() if line.split()))
for commit in (p['base'], p['head'], c['parent']):
    require(git('cat-file', '-t', commit).strip() == b'commit')
header = git('cat-file', 'commit', c['commit']).split(b'\n\n', 1)[0].splitlines()
require([x[7:].decode('ascii') for x in header if x.startswith(b'parent ')] == [c['parent'], p['head']])
require([x[5:].decode('ascii') for x in header if x.startswith(b'tree ')] == [c['tree']])
require(git('cat-file', '-t', c['tree']).strip() == b'tree')
git('merge-base', '--is-ancestor', p['base'], p['head'])
paths = git('diff', '--name-only', '--no-ext-diff', '--no-textconv', '--no-renames', '-z', p['base'], p['head'], '--')
for path in paths.split(b'\0'):
    if path:
        text = path.decode('utf-8')
        require(any(scope == '*' or text == scope or text.startswith(scope+'/') for scope in p['allowed_paths']))
current = git('rev-parse', '--verify', ref+'^{commit}').strip().decode('ascii')
if current == c['commit']:
    require(has_intent)
    state = 'already_published'
elif current == c['parent']:
    state = 'not_published'
else:
    state = 'target_moved'
print(state, current)
"#;
