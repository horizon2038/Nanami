"""Controlled joint replacement for an Alpha/Alter VM endpoint change."""


def check_sources(files):
    # Both sides compile the protocol and use it only after a versioned
    # bind. Never allow a donor with a different kernel or boot policy.
    shared = {'nanami/servers/uapi/src/os.rs',
              'nanami/servers/libs/nanami-runtime/src/vm_worker.rs',
              'nanami/src/nanami_core/alpha/vm_worker.rs',
              'nanami/src/nanami_core/alpha/vm_worker/supervisor.rs',
              'nanami/src/nanami_core/alpha/vm_worker/local.rs'}
    for path in files:
        if path not in shared and not path.startswith(('tests/', 'docs/')):
            raise ValueError('unrelated VM worker source change: ' + path)


def placement(original, cpu):
    if cpu not in (0, 1):
        raise ValueError('expected supervisor CPU 0 or 1')
    rule = b'@placement 21 0\n'
    rules = [line for line in original.splitlines() if line.startswith(b'@placement 21 ')]
    if (original.splitlines().count(b'@fork-local 4') != 1 or rules != [rule.rstrip()]
            or original.count(rule) != 1):
        raise ValueError('unexpected placement policy in donor')
    updated = original.replace(rule, f'@placement 21 {cpu}\n'.encode())
    if len(updated) != len(original):
        raise ValueError('boot list changed length')
    return updated


def check_pair(a, b):
    expected = {'alpha', 'alter-linux'}
    if set(a['binaries']) != set(b['binaries']) or {
            name for name, digest in a['binaries'].items()
            if b['binaries'][name] != digest} != expected:
        raise ValueError('expected only the two VM worker endpoints to change')
    if (a['placement_boot_list'] != b['placement_boot_list']
            or a['firmware'] != b['firmware'] or a['build_bundle'] != b['build_bundle']):
        raise ValueError('different VM worker placement, firmware or donor')
    for m in (a, b):
        server = m['alter_build']
        if (server['commit'] != m['commit'] or server['sha256'] != m['binaries']['alter-linux']
                or server['receiver'] != m['utd']['receiver']
                or server['receiver_sha256'] != server['receiver']['sha256']
                or server['receiver_sha256'] != a['alter_build']['receiver_sha256']
                or m['utd']['session_sha256'] != a['utd']['session_sha256']):
            raise ValueError('unexpected VM worker supervisor or receiver')
        check_sources(m['alpha_build']['files'])
        check_sources(server['files'])
