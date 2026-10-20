# Guest filesystem release blocker

The shipping boundary covers every parser of guest-controlled filesystem bytes:
identity/account updates, ext4 check/growth, and squashfs import. Host mount
namespaces alone cannot isolate the host kernel from filesystem parser bugs.
The implementation uses a separate KVM libguestfs appliance and a trusted static
worker for identity/account changes. Host code copies raw ext4 bytes but never
mounts or unpacks the guest filesystem.

The security rationale follows the [libguestfs security model](https://libguestfs.org/guestfs-security.1.html).
Explicit raw drive formats, explicit ext4/squashfs mounts, no network, an
unprivileged VMM and bounded output are mandatory. The
[libguestfs backend settings](https://libguestfs.org/guestfs.3.html#backend-settings)
must require KVM rather than silently falling back to emulation.

## Implementation and verification sequence

1. Add boundary regression tests to the frozen pre-cutover host source; prove
   that import, growth and identity still invoke host filesystem parsers.
2. Cut the production host paths over to a bounded typed appliance interface.
   Generate SSH host keys in private trusted host scratch, pass only that key
   pair and public operator/CA data into the appliance, and derive known_hosts
   from the original trusted generated public key.
3. Gate all disk access on a durable helper ownership intent. A failed or
   interrupted helper preserves the dataset, state and scratch. No automatic
   destructive rollback is allowed while a helper might hold the disk.
4. Verify the host lifecycle, account policy, crash refusal and bounded worker
   protocol using trusted directory fixtures. These tests do not establish an
   appliance or platform isolation claim.
5. Qualify the installed appliance and systemd sandbox on an approved host:
   forced KVM; no host mounts, host credentials or network; exact staged devices;
   helper identity and cgroup/resource limits; interrupted client/helper cleanup;
   strict bounded output; guest symlink/account adversarial fixtures; fresh
   import/grow/create/account reconciliation and final jailed guest boot.

## Operational contract

Provision a trusted root-owned static worker, Python runner, Python libguestfs
binding, fixed appliance, supported systemd sandbox and reserved numeric helper
UID/GID (at least 65536). Paths and ancestry must not be writable by untrusted
users. Runtime dependencies are not installed by Hearth. Missing prerequisites
fail closed, including when unsafe direct VMM development mode is selected.
The systemd version must support `PrivatePIDs`; cgroup-v2 memory and pids must
already be delegated beneath system.slice. Hearth never enables controllers.

The per-operation transient unit is named from a random token. The global
`filesystem-incomplete.json` record is durable before launch and contains no
keys. Success requires a valid matching response and fully stopped helper.
Any failure retains the record and private scratch. Its recovery is deliberately
conservative: reboot the host, then run `hearth-host filesystem reconcile`.
The boot identity must differ. That command clears only global writer ownership;
it preserves failed scratch and per-machine account/growth markers. Retry the
explicit account list or growth operation afterward. There is no same-boot
override or automatic scratch deletion on failure. A reboot is an operator
action; this task does not initiate one.

The worker's sentinel is an accidental-invocation guard, not security evidence:
a guest can forge its own files. Isolation is established by the outer appliance
launcher, never by trusting the guest filesystem.

## Still blocked

The aarch64 fcnest inventory found no guestfish, QEMU system binary, supermin,
Python guestfs binding or fixed appliance. Its approximately 1.94 GiB guest free
space is insufficient for substantive image work. No installation, image build,
VM lifecycle change or further shared-target deletion is authorized here.

The x86_64 platform gate remains blocked until the user supplies an approved
exact SSH host/user and the control-plane issuance path for a five-minute
machine-scoped certificate. An aarch64 fixture pass cannot clear that gate.
