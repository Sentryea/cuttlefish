#!/usr/bin/env python3
"""Four PipeWire tool doubles sharing a registry in an isolated test directory."""
import json
import os
from pathlib import Path
import signal
import struct
import sys
import time

root = Path(os.environ['CUTTLEFISH_TEST_PW_DIR'])
tool = Path(sys.argv[0]).name
args = sys.argv[1:]
pid = os.getpid()


def arg(flag):
    return args[args.index(flag) + 1]


def save(path, value):
    tmp = path.with_suffix('.tmp-' + str(pid))
    tmp.write_text(json.dumps(value))
    tmp.replace(path)


def die(text):
    sys.exit(text)


def node(nid, props, ins=(), outs=()):
    objects = [{'id': nid, 'type': 'PipeWire:Interface:Node',
                'info': {'state': 'running', 'props': props}}]
    for direction, first, positions in [('in', 1, ins), ('out', 34, outs)]:
        for index, channel in enumerate(positions):
            objects.append({'id': nid + first + index, 'type': 'PipeWire:Interface:Port',
                            'info': {'direction': {'in': 'input', 'out': 'output'}[direction],
                                     'props': {'port.id': index, 'node.id': nid, 'port.direction': direction,
                                               'port.name': direction + '_' + channel, 'audio.channel': channel}}})
    return objects


stereo = ['FL', 'FR']

def base():
    sink = (root / 'default').read_text() if (root / 'default').exists() else 'alsa.speakers'
    objs = [{'id': 1, 'type': 'PipeWire:Interface:Metadata', 'props': {'metadata.name': 'default'},
             'metadata': [{'subject': 0, 'key': 'default.audio.sink', 'type': 'Spa:String:JSON', 'value': {'name': sink}}]},
            {'id': 4, 'type': 'PipeWire:Interface:Client', 'info': {'props': {
                'application.process.binary': 'browser', 'application.name': 'Browser'}}}]
    for nid, name in [(100, 'alsa.speakers'), (200, 'alsa.headphones')]:
        layout = ['FL', 'FR', 'FC', 'LFE', 'RL', 'RR', 'SL', 'SR'] if nid == 100 and (root / 'surround').exists() else stereo
        objs += node(nid, {'node.name': name, 'media.class': 'Audio/Sink'}, layout, layout)
    objs += node(300, {'node.name': 'alsa.mic', 'media.class': 'Audio/Source'}, outs=['MONO'])
    app_id = int((root / 'app-id').read_text()) if (root / 'app-id').exists() else 400
    objs += node(app_id, {'node.name': 'web.audio', 'media.class': 'Stream/Output/Audio', 'client.id': '4'}, outs=stereo)
    if (root / 'second-tab').exists():
        objs += node(600, {'node.name': 'web.tab', 'media.class': 'Stream/Output/Audio', 'client.id': 4}, outs=['MONO'])
    objs += node(700, {'node.name': 'mic-client', 'media.class': 'Stream/Input/Audio', 'application.name': 'Recorder'}, ins=stereo)
    return objs, [(app_id + 34, 101), (app_id + 35, 102)]


def registry():
    objs, links = base()
    pairs = {}
    for path in root.glob('owner-*.json'):
        number = int(path.stem.split('-')[1])
        try:
            os.kill(number, 0)
        except ProcessLookupError:
            continue
        item = json.loads(path.read_text())
        objs.extend(item['objects'])
        if 'ends' in item:
            sink, source = item['ends']
            pairs[sink] = source
            pairs[source] = sink
    ports = {o['id']: o['info']['props'] for o in objs if o['type'].endswith(':Port')}
    for path in root.glob('link-*-*'):
        _, out, into = path.name.split('-')
        if int(out) in ports and int(into) in ports:
            links.append((int(out), int(into)))
    return objs, ports, links, pairs


def register(objects, ends=None):
    value = {'objects': objects}
    if ends:
        value['ends'] = ends
    save(root / f'owner-{pid}.json', value)


def wait_graph(local, recording):
    # Unconnected DSP inputs are silent. Follow the actual links, including
    # mirrored mono and parallel app streams. A player needs a client to read it.
    while True:
        objs, ports, links, pairs = registry()
        routes = [[] for _ in positions]
        for out, into in links:
            ours, peer = (into, out) if recording else (out, into)
            if ports[ours]['node.id'] == local:
                routes[ports[ours]['port.id']].append(ports[peer])
        connected = any(routes) if recording else all(routes)
        if connected:
            names = {o['id']: o['info']['props']['node.name'] for o in objs if o['type'].endswith(':Node')}
            return [[(names[pairs.get(p['node.id'], p['node.id'])], p['port.id']) for p in route] for route in routes]
        time.sleep(.008)


def capture(routes):
    # Sources are three frames written by the test at the app, monitor or
    # public sink. They only reach pw-cat through the mock graph and loopback.
    frames = [[sum(json.loads((root / (name + '.input')).read_text())[frame][ch] for name, ch in route)
               for route in routes] for frame in range(3)]
    data = b''.join(struct.pack('=f', sample) for frame in frames for sample in frame)
    os.write(1, data[:3])
    time.sleep(.025)
    os.write(1, data[3:13])
    time.sleep(.025)
    os.write(1, data[13:])


def playback(routes, frame):
    values = struct.unpack('=' + 'f' * (len(positions) * 3), frame)
    dest = {}
    for ch, route in enumerate(routes):
        for name, index in route:
            frames = dest.setdefault(name, [[None] * len(positions) for _ in range(3)])
            for i in range(3):
                frames[i][index] = values[i * len(positions) + ch]
    for name, frames in dest.items():
        save(root / (name + '.output'), frames)


if tool == 'pw-dump':
    if (root / 'offline').exists():
        die('connection refused by fixture')
    objs, ports, links, _ = registry()
    objs += [{'id': 800 + i, 'type': 'PipeWire:Interface:Link', 'info': {
        'output-node-id': ports[out]['node.id'], 'output-port-id': out,
        'input-node-id': ports[into]['node.id'], 'input-port-id': into, 'state': 'active'}}
             for i, (out, into) in enumerate(links)]
    print(json.dumps(objs))
elif tool == 'pw-link':
    nodes, ports, _, _ = registry()
    out, into = map(int, args[-2:])
    if ports.get(out, {}).get('port.direction') != 'out' or ports.get(into, {}).get('port.direction') != 'in':
        die('invalid port direction or stale global ID')
    path = root / f'link-{out}-{into}'
    if '--disconnect' in args:
        if not path.exists():
            die('attempted to remove an existing speaker route')
        path.unlink()
    else:
        path.touch()
        producer = ports[out]['node.id']
        if (root / 'eager-player').exists() and any(
                o['id'] == producer and o['info']['props']['node.name'].startswith('io.soundrouter.tap.') for o in nodes):
            while not (root / f'consumed-{producer}').exists():
                time.sleep(.008)
elif tool == 'pw-loopback':
    positions = arg('--channel-map').strip('[] ').split(', ')
    assert len(positions) == int(arg('--channels'))
    capture_props, playback_props = map(json.loads, [arg('--capture-props'), arg('--playback-props')])
    assert capture_props['node.autoconnect'] is False and playback_props['node.autoconnect'] is False
    if (root / 'reject-name').exists() and (root / 'reject-name').read_text() == playback_props['node.description'] and playback_props['media.class'] == 'Audio/Source':
        die('loopback module rejected recording endpoint')
    first = 4096 + pid * 256
    rows = node(first, capture_props, ins=positions, outs=positions if capture_props['media.class'] == 'Audio/Sink' else [])
    rows += node(first + 80, playback_props, outs=positions)
    if (root / 'missing-port').exists():
        rows.pop()
    register(rows, [first, first + 80])
    signal.pause()
elif tool == 'pw-cat':
    legacy = (root / 'legacy').exists()
    if '--help' in args:
        print('--record --playback' if legacy else '--record --playback --raw')
        sys.exit(0)
    assert ('--raw' in args) == (not legacy) and args[-1] == '-' and arg('--format') == 'f32'
    assert arg('--target') == '0'
    props = json.loads(arg('--properties'))
    positions = arg('--channel-map').split(',')
    assert len(positions) == int(arg('--channels'))
    record = '--record' in args
    props['media.class'] = 'Stream/Input/Audio' if record else 'Stream/Output/Audio'
    local = 4096 + pid * 256
    register(node(local, props, ins=positions if record else (), outs=() if record else positions))
    save(root / f'cat-{pid}.json', {'args': args, 'name': props['node.name']})
    # The test plays its finite record probe after Stream::open returns, when
    # all the initial links have been installed.
    while record and not (root / 'play-probe').exists():
        time.sleep(.008)
    if record:
        capture(wait_graph(local, True))
    else:
        # A player can enter fread while the remaining channels are still
        # negotiating. Only let the first link return once PCM is available.
        frame = sys.stdin.buffer.read(4 * len(positions) * 3)
        (root / f'consumed-{local}').touch()
        playback(wait_graph(local, False), frame)
    if (root / 'cat-error').exists():
        die('PCM client lost its server')
    signal.pause()
else:
    die('unknown fixture tool')
