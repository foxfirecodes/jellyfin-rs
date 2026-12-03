"""Extract pinned Web and Android SDK method/path contracts for the source inventory."""

import base64
import hashlib
import json
import re
import tarfile
import zipfile
from collections import defaultdict


SDK_JS = re.compile(r'\b(\w+): async \([^\n]*?\) => \{(.*?)(?=\n        \w+: async |\Z)', re.S)
SDK_KOTLIN = re.compile(r'^\s*public (?:suspend )?fun (\w+)\((.*?)(?=^\s*public (?:suspend )?fun |\Z)', re.M | re.S)
LEGACY_METHOD = re.compile(r'^    (?:async )?(\w+)\([^\n]*\) \{(.*?)(?=^    \}|\Z)', re.M | re.S)


def web_sdk(archive):
    # The public image URL helper is implemented outside the generated classes.
    image = archive.extractfile('package/lib/utils/api/image-urls-api.js').read().decode()
    helper = re.search(r'getItemImageUrlById\([^\n]+\{.*?url: `([^`]+)`', image, re.S)
    if helper:
        yield 'getItemImageUrlById', 'GET ' + helper[1].replace('${', '{')
    for member in archive.getmembers():
        if not re.fullmatch(r'package/lib/generated-client/api/[^/]+\.js', member.name):
            continue
        text = archive.extractfile(member).read().decode()
        for name, body in SDK_JS.findall(text):
            path = re.search(r'const localVarPath = `([^`]+)`', body)
            method = re.search(r"localVarRequestOptions = \{ method: '([A-Z]+)'", body)
            if path and method:
                yield name, method[1] + ' ' + path[1]
                if method[1] == 'GET':
                    yield name + 'Url', method[1] + ' ' + path[1]


def android_sdk(archive):
    for filename in archive.namelist():
        if not re.search(r'/operations/\w+Api\.kt$', filename):
            continue
        for name, body in SDK_KOTLIN.findall(archive.read(filename).decode()):
            request = re.search(r'\bapi\.`?(get|post|head|delete|patch|put|createUrl)`?(?:<[^\n]+>)?\("(/[^"\n]+)"', body)
            if request:
                method = 'GET' if request[1] == 'createUrl' else request[1].upper()
                yield name, method + ' ' + request[2]


def legacy_sdk(archive):
    mapping = json.load(archive.extractfile('package/dist/jellyfin-apiclient.js.map'))
    files = ('/src/apiClient.js', '/src/apiClientCore.js', '/src/connectionManager.js')
    for name, text in zip(mapping['sources'], mapping['sourcesContent']):
        if not name.endswith(files):
            continue
        for operation, body in LEGACY_METHOD.findall(text):
            paths = re.findall(r"this\.getUrl\(\s*(['\"`])([^'\"`]+)\1", body)
            if not paths:
                continue
            methods = set(re.findall(r"\b(?:type|method):\s*['\"](GET|POST|PUT|DELETE|HEAD|PATCH)['\"]", body))
            if re.search(r'\bgetJSON\(|\bfetch\(|\bgetScaledImageUrl\b', body):
                methods.add('GET')
            if not methods and operation.lower().endswith('url'):
                methods.add('GET')
            for _, raw_path in paths:
                if not methods or raw_path.startswith(('http', '${path}')):
                    continue
                if len(methods) != 1:
                    continue  # Resolve method-dependent branches in the reviewed call-site notes.
                route = '/' + re.sub(r'\$\{([^}]+)\}', r'{\1}', raw_path.lstrip('/'))
                yield operation, f'{next(iter(methods))} {route}'


def extract(directory, package_lock, operation_use):
    locked = json.loads(package_lock.read_text())['packages']
    contracts = defaultdict(set)
    inputs = (
        ('SDK', 'web-sdk.tgz', 'node_modules/@jellyfin/sdk', web_sdk),
        ('apiclient', 'web-apiclient.tgz', 'node_modules/jellyfin-apiclient', legacy_sdk),
    )
    for kind, filename, package, extract_sdk in inputs:
        path = directory / filename
        integrity = 'sha512-' + base64.b64encode(hashlib.sha512(path.read_bytes()).digest()).decode()
        if integrity != locked[package]['integrity']:
            raise ValueError(f'{filename} differs from the Web package lock')
        with tarfile.open(path) as archive:
            for operation, route in extract_sdk(archive):
                if operation in operation_use[kind]:
                    contracts[kind, operation].add(route)
    with zipfile.ZipFile(directory / 'android-sdk.jar') as archive:
        for operation, route in android_sdk(archive):
            if operation in operation_use['Kotlin SDK']:
                contracts['Kotlin SDK', operation].add(route)
    return contracts
