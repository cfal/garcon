import base64
import json
import os
import re
import shlex
import signal
import subprocess
import sys
import tempfile
from contextlib import ExitStack, contextmanager
from pathlib import Path


@contextmanager
def stage(name):
    try:
        yield
    except Exception:
        sys.exit('Failed: ' + name)


def run(*args, **options):
    return subprocess.run(args, check=True, capture_output=True, timeout=40, **options).stdout


def security(*args):
    return shlex.split(run('/usr/bin/security', *args).decode())


def private(command):
    run('/usr/bin/security', '-i', input=(command + '\n').encode())


def export_identity(material, password):
    certificate = base64.b64decode(material['certificateDerBase64'], validate=True)
    if len(certificate) > 4096:
        raise ValueError()
    cert, writer = os.pipe()
    secret, sender = os.pipe()
    try:
        with os.fdopen(writer, 'wb') as out:
            out.write(b'-----BEGIN CERTIFICATE-----\n' + base64.encodebytes(certificate) + b'-----END CERTIFICATE-----\n')
        with os.fdopen(sender, 'wb') as out:
            out.write((password + '\n').encode())
        return run('/usr/bin/openssl', 'pkcs12', '-export', '-inkey', '/dev/stdin', '-in', f'/dev/fd/{cert}',
                   '-passout', f'fd:{secret}', '-keypbe', 'PBE-SHA1-3DES', '-certpbe', 'PBE-SHA1-3DES', '-macalg', 'sha1',
                   input=material['privateKeyPem'].encode(), pass_fds=(cert, secret))
    finally:
        os.close(cert)
        os.close(secret)


def archive(material, folder):
    password, uuid = material['password'], material['profileUuid']
    if not re.fullmatch('[0-9a-f]{64}', password) or not re.fullmatch('^[0-9a-fA-F]{8}(?:-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12}$', uuid):
        raise ValueError()
    profile = Path.home() / 'Library/Developer/Xcode/UserData/Provisioning Profiles' / (uuid + '.mobileprovision')
    profile.parent.mkdir(parents=True, exist_ok=True)
    chain = str(folder / 'release.keychain-db')
    package = folder / 'identity.p12'
    package.write_bytes(export_identity(material, password))
    original = security('list-keychains', '-d', 'user')
    try:
        previous = security('default-keychain', '-d', 'user')
    except subprocess.CalledProcessError:
        previous = []
    with ExitStack() as cleanup:
        private(f'create-keychain -p {password} {shlex.quote(chain)}')
        cleanup.callback(security, 'delete-keychain', chain)
        if original:
            cleanup.callback(security, 'list-keychains', '-d', 'user', '-s', *original)
        if previous:
            cleanup.callback(security, 'default-keychain', '-d', 'user', '-s', previous[0])
        security('set-keychain-settings', '-lut', '2700', chain)
        security('list-keychains', '-d', 'user', '-s', chain)
        security('default-keychain', '-d', 'user', '-s', chain)
        private(f'unlock-keychain -p {password} {shlex.quote(chain)}')
        private(f'import {shlex.quote(str(package))} -k {shlex.quote(chain)} -P {password} -T /usr/bin/codesign')
        package.unlink()
        private(f'set-key-partition-list -S apple-tool:,apple:,codesign: -s -k {password} {shlex.quote(chain)}')
        with stage('CODESIGN'):
            sample = folder / 'sample'
            sample.write_bytes(b'Garcon')
            run('/usr/bin/codesign', '--force', '--sign', 'Apple Distribution', '--keychain', chain, str(sample))
        with stage('PROFILE'), profile.open('xb') as installed:
            cleanup.callback(profile.unlink)
            installed.write(base64.b64decode(material['profileBase64'], validate=True))
        env = dict(os.environ, APPLE_DEVELOPMENT_TEAM=material['team'], IOS_PROVISIONING_PROFILE_UUID=uuid)
        with stage('ARCHIVE'):
            subprocess.run(['/bin/bash', 'native/scripts/ios-archive.sh'], env=env, check=True)


if __name__ == '__main__':
    for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
        signal.signal(sig, lambda *_: sys.exit(1))
    with stage('KEYCHAIN'), tempfile.TemporaryDirectory(dir='/var/tmp') as directory:
        archive(json.load(sys.stdin), Path(directory))
