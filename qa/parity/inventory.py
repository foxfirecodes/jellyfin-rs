#!/usr/bin/env python3
"""Regenerate the source inventories for the Jellyfin parity tracker."""

import argparse
import re

from sdk_routes import extract
from collections import Counter, defaultdict
from dataclasses import dataclass
from pathlib import Path


ROOT = Path(__file__).resolve().parents[2]
OUT = Path(__file__).resolve().parent
OFFICIAL = ROOT / 'original/jellyfin'
WEB = ROOT / 'original/jellyfin-web'
ANDROID = ROOT / 'original/jellyfin-android'
DESKTOP = ROOT / 'original/jellyfin-desktop'
STATUS = {'I': 'Implemented', 'P': 'Partially implemented', 'N': 'Not implemented', 'A': 'Not applicable'}


def source(path, line=None, label=None):
    target = '../../' + path.relative_to(ROOT).as_posix()
    if line:
        target += f'#L{line}'
    return f'[{label or path.name}]({target})'


def line_number(content, position):
    return content.count('\n', 0, position) + 1


def table(headers, rows):
    def row(values):
        return '| ' + ' | '.join(str(value).replace('|', r'\|') for value in values) + ' |\n'
    return row(headers) + row(['---'] * len(headers)) + ''.join(map(row, rows))


@dataclass(frozen=True)
class Route:
    method: str
    path: str
    handler: str
    file: Path
    line: int

    @property
    def key(self):
        return self.method, re.sub(r'\{[^}]+\}', '{}', self.path.lower())

    @property
    def location(self):
        return source(self.file, self.line, f'{self.handler}' if self.handler else self.file.name)


HTTP = re.compile(r'\[Http(Get|Post|Delete|Head|Put|Patch|Options)(?:\("([^"]*)"[^\n]*?\))?\]')
CS_ACTION = re.compile(r'^[ 	]+public (?:async )?\S[^\n(]*?\b(\w+)\(', re.MULTILINE)


def upstream_routes():
    directory = OFFICIAL / 'Jellyfin.Api/Controllers'
    tmdb = OFFICIAL / 'MediaBrowser.Providers/Plugins/Tmdb/Api/TmdbController.cs'
    for path in sorted([*directory.glob('*Controller.cs'), tmdb]):
        code = path.read_text()
        declaration = re.search(r'\bclass\s+(\w+)Controller\b', code)
        prefix = re.search(r'^\s*\[Route\("([^"]*)"\)\]', code[:declaration.start()], re.MULTILINE)
        base = (prefix[1] if prefix else '[controller]').replace('[controller]', declaration[1])
        matches = list(HTTP.finditer(code))
        assert len(matches) == len(re.findall(r'\[(?:Http\w+|AcceptVerbs)\b', code)), path
        for match in matches:
            template = match[2] or ''
            assert not template.startswith(('~', '/')), (path, template)
            handler = CS_ACTION.search(code, match.end())[1]
            route = '/' + '/'.join(filter(None, [base, template]))
            yield Route(match[1].upper(), route, handler, path, line_number(code, match.start()))
    # Routes mounted outside the MVC action attributes.
    startup = OFFICIAL / 'Jellyfin.Server/Startup.cs'
    middleware = OFFICIAL / 'Jellyfin.Api/Middleware'
    swagger = OFFICIAL / 'Jellyfin.Server/Extensions/ApiApplicationBuilderExtensions.cs'
    for method, path, handler, file, marker in (
        ('GET', '/', 'Root redirect', middleware / 'BaseUrlRedirectionMiddleware.cs', 'localPath ='),
        ('GET', '/web', 'Web default-file redirect', startup, 'UseDefaultFiles'),
        ('GET', '/web/', 'Web index', startup, 'UseDefaultFiles'),
        ('GET', '/web/{*path}', 'Static Web assets', startup, 'mainApp.UseStaticFiles(new'),
        ('GET', '/robots.txt', 'Web robots redirect', middleware / 'RobotsRedirectionMiddleware.cs', 'Request.Path.Equals'),
        ('GET', '/socket', 'WebSocket upgrade', middleware / 'WebSocketHandlerMiddleware.cs', 'IsWebSocketRequest'),
        ('GET', '/health', 'Health check', startup, 'MapHealthChecks'),
        ('GET', '/metrics', 'Prometheus metrics (opt-in)', startup, 'endpoints.MapMetrics'),
        ('GET', '/api-docs/openapi.json', 'OpenAPI JSON', swagger, 'c.RouteTemplate'),
        ('GET', '/api-docs/swagger/{*path}', 'Swagger UI and assets', swagger, 'c.RoutePrefix = "api-docs/swagger"'),
        ('GET', '/api-docs/redoc/{*path}', 'ReDoc and assets', swagger, 'c.RoutePrefix = "api-docs/redoc"'),
    ):
        code = file.read_text()
        yield Route(method, path, handler, file, line_number(code, code.index(marker)))


def rust_routes():
    file = ROOT / 'server/src/api.rs'
    code = file.read_text()
    code = code[:code.index('fn lowercase_api_path')]
    starts = list(re.finditer(r'\.route\(\s*"([^"]+)",\s*', code))
    assert len(starts) == code.count('.route(')
    for route in starts:
        # Read the initial Axum method and its chained methods. Inline closures
        # occur only as standalone GETs in the checked-in router.
        methods = re.match(r'(get|post|delete|put|patch|head|options)\(\s*(\w+(?:::\w+)*)?', code[route.end():])
        assert methods, route[1]
        line = line_number(code, route.start())
        yield Route(methods[1].upper(), route[1], methods[2] or 'inline', file, line)
        if methods[2]:
            tail = code[route.end() + methods.end():]
            while chained := re.match(r'\)\s*\.(post|delete|put|patch|head|options)\((\w+(?:::\w+)*)', tail):
                yield Route(chained[1].upper(), route[1], chained[2], file, line)
                tail = tail[chained.end():]


SYNC_POST = set('new join leave setnewqueue queue removefromplaylist moveplaylistitem setplaylistitem '
                'nextitem previousitem pause unpause seek stop ready buffering setignorewait ping'.split())


def matching_rust(upstream, direct):
    if upstream.key in direct:
        return direct[upstream.key], ''
    method, shape = upstream.key
    if method == 'HEAD':
        method = 'GET'  # Axum supplies a bodyless HEAD for each GET.
        if (method, shape) in direct:
            return direct[method, shape], 'Axum GET → HEAD.'
    if method == 'GET' and shape == '/system/configuration/{}':
        return direct[method, '/system/configuration/encoding'], 'Only fixed encoding and network keys; see both bindings below.'
    if method == 'POST' and shape.startswith('/syncplay/') and shape.rsplit('/', 1)[-1] in SYNC_POST:
        return direct[method, '/syncplay/{}'], 'Allowlisted action.'
    if method == 'POST' and shape in ('/items/remotesearch/movie', '/items/remotesearch/series'):
        return direct[method, '/items/remotesearch/{}'], 'Allowlisted item kind.'
    if method == 'GET' and shape in ('/videos/{}/stream', '/videos/{}/stream.{}'):
        return direct[method, '/videos/{}/{}'], 'Static source with a matching extension.'
    if method == 'GET' and shape == '/videos/{}/hls1/{}/{}.{}':
        return direct[method, '/videos/{}/hls1/main/{}'], 'Only its own generated main playlist paths.'
    if method == 'GET' and shape == '/videos/{}/trickplay/{}/{}.jpg':
        return direct[method, '/videos/{}/trickplay/{}/{}'], 'The handler accepts numeric JPEG tile filenames.'
    if method == 'GET' and shape == '/videos/{}/{}/subtitles/{}/stream.{}':
        return direct[method, '/videos/{}/{}/subtitles/{}/{}'], ''
    if method == 'GET' and shape == '/videos/{}/{}/subtitles/{}/{}/stream.{}':
        return direct[method, '/videos/{}/{}/subtitles/{}/0/{}'], 'Path start position must be 0.'
    return None, ''


def load_rules(name):
    rules = {}
    for line in (OUT / name).read_text().splitlines():
        if not line or line.startswith('#'):
            continue
        key, status, note = line.split('\t')
        assert key not in rules and all(letter in STATUS for letter in status), line
        rules[key] = status, note
    return rules


def api_inventory():
    official = list(upstream_routes())
    rust = list(rust_routes())
    direct = {route.key: route for route in rust}
    assert len(direct) == len(rust)
    assert len({route.key for route in official}) == len(official)
    rules = load_rules('api-status.tsv')
    counters = Counter()
    matched = set()
    used = set()
    sections = defaultdict(list)
    for route in official:
        candidate, detail = matching_rust(route, direct)
        if candidate:
            matched.add(candidate.key)
            key = f'{candidate.method} {candidate.path}'
            rule = key if key in rules else candidate.handler
            used.add(rule)
            status, note = rules[rule]
        else:
            status, note = 'N', 'No matching handler.'
        counters[status] += 1
        note = ' '.join(filter(None, (note, detail)))
        group = route.file.stem.removesuffix('Controller') if route.file.name.endswith('Controller.cs') else 'Host routes'
        sections[group].append((route.method, f'`{route.path}`', route.location, STATUS[status],
                                candidate.location if candidate else '—', note))
    bindings = []
    for candidate in rust:
        key = f'{candidate.method} {candidate.path}'
        rule = key if key in rules else candidate.handler
        used.add(rule)
        status, note = rules[rule]
        bindings.append((candidate.method, f'`{candidate.path}`', candidate.location, STATUS[status],
                         'Yes' if candidate.key in matched else '—', note))
    assert rules.keys() == used, sorted(rules.keys() - used)
    mvc_count = sum(route.file.name.endswith('Controller.cs') for route in official)
    totals = ', '.join(f'{counters[key]} {value.lower()}' for key, value in STATUS.items())
    doc = f'''# Server HTTP API matrix

[Parity tracker](README.md) · [Server systems](server.md)

{len(official)} upstream method/path entries ({mvc_count} controller declarations plus {len(official) - mvc_count} host entries) against {len(rust)} explicit Rust method/path bindings. Upstream entries by status are {totals}. The same Rust binding can serve multiple upstream entries.

Paths are relative to the server base URL. Case and path parameter names are normalized for comparison. Upstream rows include explicit HEAD and deprecated aliases. Framework-generated HEAD for Rust GET, CORS preflight, redirects and static asset families are represented by their owning route, so counts stay comparable between edits. Stock `/socket` is the conventional upgrade path; upstream middleware handles WebSocket upgrades independently of MVC routing. Static content contributed by plugins and routes of separately installed plugins depend on the deployment. The bundled TMDb plugin controller is included.

A partial row has working behavior and a specific contract limitation. Empty placeholders and missing concrete actions behind a wildcard count as not implemented. These are source assessments. See the server systems matrix for verification references.

'''
    headers = ('Method', 'Upstream path', 'Upstream action', 'Rust status', 'Rust handler', 'Coverage or gap')
    for section, rows in sorted(sections.items()):
        doc += f'## {section}\n\n' + table(headers, rows) + '\n'
    doc += '## Rust router bindings\n\n' + table(
        ('Method', 'Rust path', 'Rust handler', 'Status', 'Matched upstream above', 'Behavior'), bindings
    )
    return doc


WEB_PATH = re.compile(r"\bpath: '([^']*)'")


def web_route_declarations():
    apps = WEB / 'src/apps'
    paths = defaultdict(list)

    def add(scope, file, match, prefix=''):
        name = prefix + '/' + match[1] if match[1] else prefix or '/'
        paths[name].append((scope, source(file, line_number(file.read_text(), match.start()), scope)))

    for app in ('legacy', 'modern'):
        for folder in ('asyncRoutes', 'legacyRoutes'):
            for audience in ('public', 'user'):
                file = apps / app / 'routes' / folder / f'{audience}.ts'
                for match in WEB_PATH.finditer(file.read_text()):
                    add(app.title(), file, match)
    for app, files, prefix in (
        ('Dashboard', ('_asyncRoutes.ts', '_legacyRoutes.ts', 'routes.tsx'), '/dashboard'),
        ('Wizard', ('routes.tsx',), '/wizard'),
        ('Modern', ('routes.tsx',), ''),
        ('Legacy', ('routes.tsx',), ''),
    ):
        for name in files:
            file = apps / app.lower() / 'routes' / name
            for match in WEB_PATH.finditer(file.read_text()):
                if match[1] not in ('/*', 'wizard'):
                    add(app, file, match, prefix)
    # Root index, compatibility redirects, and dashboard paths stored as constants.
    root = WEB / 'src/RootAppRouter.tsx'
    add('Root', root, next(WEB_PATH.finditer(root.read_text())))
    for app, prefix in (('legacy', ''), ('modern', ''), ('wizard', '/wizard')):
        file = apps / app / 'routes/routes.tsx'
        code = file.read_text()
        paths[prefix or '/'].append((app.title(), source(file, line_number(code, code.index('index: true')), app.title())))
    file = apps / 'dashboard/routes/routes.tsx'
    code = file.read_text()
    for match in re.finditer(r"\b(?:MetadataManager|PluginConfig): '([^']+)'", code):
        add('Dashboard', file, match)
    return paths


def web_views():
    paths = web_route_declarations()
    rules = load_rules('web-view-status.tsv')
    assert paths.keys() == rules.keys(), (sorted(paths.keys() - rules.keys()), sorted(rules.keys() - paths.keys()))
    doc = f'''# Stock Web routing and view matrix

[Parity tracker](README.md) · [Client features and native views](clients.md) · [Server HTTP API](api.md)

{len(paths)} unique declared Web hash paths, including redirects and fallback paths. Official Desktop and Android render the shared Web routes with platform and role gating. Rust Desktop and Android use native destinations. Their matrix cells describe equivalent screens or flows. The hosted Web column describes the stock UI connected to the Rust server. **I** implemented, **P** partially implemented, **N** not implemented, **—** not applicable. Source assessments include expected backend availability.

'''
    rows = []
    for path in sorted(paths):
        statuses, note = rules[path]
        refs = ', '.join(link for _, link in paths[path])
        rows.append((f'`#{path}`', refs, *[status.replace('A', '—') for status in statuses], note))
    doc += table(('Hash path', 'Upstream declarations', 'Rust Desktop', 'Rust Android',
                  'Stock Web on Rust', 'Equivalent / missing behavior'), rows)
    return doc + web_library_tabs()


def web_library_tabs():
    file = WEB / 'src/apps/modern/features/libraries/constants/libraryRoutes.ts'
    code = file.read_text()
    matches = list(WEB_PATH.finditer(code))
    rules = load_rules('web-tab-status.tsv')
    rows = []
    for i, match in enumerate(matches):
        end = matches[i + 1].start() if i + 1 < len(matches) else len(code)
        block = code[match.end():end]
        for tab in re.finditer(r"label: '([^']+)',\s*view: LibraryTab\.(\w+)(,\s*isDefault: true)?", block):
            key = f'{match[1]} {tab[2]}'
            statuses, detail = rules.pop(key)
            row = source(file, line_number(code, match.end() + tab.start()), tab[1])
            rows.append((f'`#{match[1]}`', row, 'Yes' if tab[3] else '—',
                         *[status.replace('A', '—') for status in statuses], detail))
    assert not rules, sorted(rules)
    doc = f'\n## Library tabs\n\n{len(rows)} tab declarations in the modern Web library map.\n\n'
    doc += table(('Library', 'Upstream tab', 'Default', 'Rust Desktop', 'Rust Android',
                  'Stock Web on Rust', 'Coverage'), rows)
    doc += '''
### Legacy tab sets

These use the behavior rows above where the labels match. Legacy Shows calls the Studios-equivalent tab Networks.

| Path | Tabs in order | Source |
| --- | --- | --- |
| `#/movies` | Movies, Suggestions, Favorites, Collections, Genres | [Movies controller](../../original/jellyfin-web/src/apps/legacy/controllers/movies/moviesrecommended.js) |
| `#/tv` | Shows, Suggestions, Upcoming, Genres, Networks, Episodes | [Shows controller](../../original/jellyfin-web/src/apps/legacy/controllers/shows/tvrecommended.js) |
| `#/music` | Albums, Suggestions, Album Artists, Artists, Playlists, Songs, Genres | [Music controller](../../original/jellyfin-web/src/apps/legacy/controllers/music/musicrecommended.js) |
| `#/livetv` | Programs, Guide, Channels, Recordings, Schedule, Series | [Live TV controller](../../original/jellyfin-web/src/apps/legacy/controllers/livetv/livetvsuggested.js) |

### User administration tabs

All four are absent as native Rust destinations. In stock Web on Rust, Profile and Access are partial, Parental Control lacks backend behavior, and Password supports password changes and reset by an administrator. See S22–S30 in the [server matrix](server.md). [Stock user editor](../../original/jellyfin-web/src/apps/dashboard/routes/users/edit.tsx)
'''
    return doc


# A getUrl operand may be a literal, a template, a variable, or concatenated pieces.
JS_URL_PART = r'''(?:'[^'\n]*'|"[^"\n]*"|`[^`\n]*`|[\w.$]+|\([^()\n]*\))'''
JS_CALLS = (
    ('SDK', re.compile(r'\b(get\w+Api\([^()\n]*\)|\w+Api)\s*(?:\?\.|\.)\s*(\w+)\s*\(')),
    ('apiclient', re.compile(r'\b(?:[aA]piClient)\??\.\s*(\w+)\s*\(')),
    ('Web URL builder', re.compile(rf'\.getUrl\(\s*({JS_URL_PART}(?:[ \t]*\+[ \t]*{JS_URL_PART})*)')),
)


def client_dependencies(sdk_sources=None):
    doc = '''# Stock client API call-site inventory

[Parity tracker](README.md) · [HTTP API matrix](api.md) · [Rust outbound routes](rust-client-api.md)

The stock clients consume the server API. Their view routing is in the [Web matrix](web-views.md). Desktop adds native probes/bridges, and Android adds Jellyfin Kotlin SDK consumers. The HTTP binding column resolves named operations from the pinned SDK sources where a binding can be traced with source patterns. The [HTTP matrix](api.md) is the method/path declaration inventory. A dash means the operation is a local helper or a binding was not resolved by the source extractor. Server-provided playback URLs and dynamically computed paths resolve at runtime. Each group gives up to five first references per operation, and the total number of source matches.

## Native probes and dynamic requests

| Client | Method / path or transport | Source |
| --- | --- | --- |
| Web (also inside native shells) | `GET /System/Info` to validate saved credentials and `GET /System/Info/Public` for connection attempts. | [Web connection manager](../../original/jellyfin-web/src/lib/jellyfin-apiclient/connectionManager.js) |
| Web | `GET /socket` WebSocket upgrade owned by `jellyfin-apiclient`. | [Web API client integration](../../original/jellyfin-web/src/utils/jellyfin-apiclient) |
| Web | `GET /Videos/{id}/stream.{container}`, `GET /Audio/{id}/stream.{container}`, server-supplied `TranscodingUrl`, subtitle `DeliveryUrl` and manifest assets. | [Playback manager](../../original/jellyfin-web/src/components/playback/playbackmanager.js) |
| Web | `POST /Items/{id}/RemoteSearch/Subtitles/{subtitleId}` and `DELETE /Videos/{id}/Subtitles/{index}` use computed URLs. | [Subtitle editor](../../original/jellyfin-web/src/components/subtitleeditor/subtitleeditor.js) |
| Desktop | `GET /System/Info/Public`, GET/redirect probes to the entered server and resolved Web URL, and external `GET` of the Desktop GitHub release redirect. | [Qt SystemComponent](../../original/jellyfin-desktop/src/system/SystemComponent.cpp) |
| Android | UDP server discovery and server-address checks use the Kotlin SDK discovery module. WebView navigation then loads the server URL. | [ConnectionHelper](../../original/jellyfin-android/app/src/main/java/org/jellyfin/mobile/setup/ConnectionHelper.kt), [WebView](../../original/jellyfin-android/app/src/main/java/org/jellyfin/mobile/webapp/WebViewFragment.kt) |
| Android | Native engines read server-supplied stream/manifest and subtitle URLs. Managed downloads use native file/art/subtitle workflows. | [Media source](../../original/jellyfin-android/app/src/main/java/org/jellyfin/mobile/player/source), [Downloader](../../original/jellyfin-android/app/src/main/java/org/jellyfin/mobile/downloads) |

'''
    groups = {}
    for title, base, patterns, extensions in (
        ('Stock Web (also used by the native shells)', WEB / 'src', JS_CALLS, {'.ts', '.tsx', '.js', '.jsx'}),
        ('Stock Desktop native shell', DESKTOP, (
            ('Qt bridge', re.compile(r'\b(?:window\.)?api\.(\w+)\.(\w+)\s*\(')),
            ('Network / config URL', re.compile(r'["\']((?:https?://|/System/|/web/)[^"\'\s]*)["\']')),
        ), {'.cpp', '.qml', '.js'}),
        ('Stock Android native shell', ANDROID / 'app/src', (
            ('Kotlin SDK', re.compile(r'\b(\w+Api)\s*\.\s*(\w+)\s*\(')),
            ('URL builder', re.compile(r'\b(createUrl|resolve|loadUrl)\(\s*("[^"\n]+")')),
        ), {'.kt'}),
    ):
        operations = defaultdict(list)
        for file in sorted(base.rglob('*')):
            if file.suffix not in extensions or '.git' in file.parts or 'tests' in file.parts or 'external' in file.parts:
                continue
            if title.startswith('Stock Desktop') and file.relative_to(base).parts[0] not in ('native', 'src'):
                continue
            code = file.read_text()
            for kind, pattern in patterns:
                for match in pattern.finditer(code):
                    operation = '.'.join(match.groups())
                    if kind == 'Web URL builder' and operation[0] in '\'"`' and operation[-1] == operation[0]:
                        if operation[0] == '`' or operation.count(operation[0]) == 2:
                            operation = operation[1:-1]
                    operations[kind, operation].append((file, line_number(code, match.start())))
        groups[title] = operations

    file = OUT / 'stock-sdk-routes.tsv'
    if sdk_sources:
        operation_use = defaultdict(set)
        for operations in groups.values():
            for kind, expression in operations:
                operation_use[kind].add(expression.rsplit('.', 1)[-1])
        contracts = extract(sdk_sources, WEB / 'package-lock.json', operation_use)
        file.write_text('# SDK family<TAB>operation<TAB>HTTP route\n' + ''.join(
            f'{kind}\t{operation}\t{route}\n'
            for (kind, operation), routes in sorted(contracts.items())
            for route in sorted(routes)
        ))
    contracts = defaultdict(set)
    for line in file.read_text().splitlines():
        if line and not line.startswith('#'):
            kind, operation, route = line.split('\t')
            contracts[kind, operation].add(route)

    for title, operations in groups.items():
        doc += f'## {title}\n\n'
        rows = []
        for (kind, operation), occurrences in sorted(operations.items()):
            references = {}
            for file, line in occurrences:
                references.setdefault(file, line)
            links = [source(file, line) for file, line in references.items()]
            listing = ', '.join(links[:5])
            if len(links) > 5:
                listing += f' and {len(links) - 5} more files'
            routes = contracts[kind, operation.rsplit('.', 1)[-1]]
            resolved = ', '.join(f'`{route}`' for route in sorted(routes)) or '—'
            rows.append((kind, f'`{operation}`', resolved, len(occurrences), listing))
        doc += table(('Surface', 'Operation or URL template', 'HTTP binding', 'Matches', 'Source'), rows) + '\n'
    return doc


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--check', action='store_true', help='fail if the generated inventory differs')
    parser.add_argument('--sdk-sources', type=Path, help='refresh SDK bindings from the three pinned archives')
    args = parser.parse_args()
    if args.sdk_sources and args.check:
        parser.error('--sdk-sources refreshes the snapshot and cannot be combined with --check')
    for repo in (OFFICIAL, WEB, ANDROID, DESKTOP):
        if not (repo / '.git').exists():
            parser.error(f'Missing upstream checkout at {repo}')
    stale = []
    for name, generate in (('api.md', api_inventory), ('web-views.md', web_views),
                           ('stock-client-api.md', lambda: client_dependencies(args.sdk_sources))):
        output = OUT / name
        content = generate()
        if args.check:
            if not output.exists() or output.read_text() != content:
                stale.append(name)
        else:
            output.write_text(content)
        print(f'{name}: {len(content.splitlines())} lines')
    if stale:
        parser.exit(1, 'Stale inventories: ' + ', '.join(stale) + '\n')


if __name__ == '__main__':
    main()
