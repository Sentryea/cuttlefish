"""Independent localhost peer for the ignored Rust interoperability test (Python stdlib)."""
import ctypes as C
from ctypes.util import find_library
from contextlib import ExitStack
from math import cos, hypot, sin, tau
import os
import socket
import struct
import sys

RATE, SAMPLES = 48000, 960
TONES = (400, 1000, 1850)
V2 = struct.Struct('>BBBHIHB')
V1 = struct.Struct('>BBH')


def check_tone(pcm, channel):
    for i, hz in enumerate(TONES):
        step = tau * hz / RATE
        real = sum(x * cos(n * step) for n, x in enumerate(pcm))
        imag = sum(x * sin(n * step) for n, x in enumerate(pcm))
        amplitude = 2 * hypot(real, imag) / SAMPLES
        assert (amplitude > 0.22 if i == channel else amplitude < 0.04), (channel, hz, amplitude)


def run(version, return_port, application, return_frames, kbps):
    name = os.environ.get('OPUS_LIBRARY') or find_library('opus')
    if not name:
        raise RuntimeError('Set OPUS_LIBRARY to the system libopus shared library')
    opus = C.CDLL(name)
    byte_ptr = C.POINTER(C.c_ubyte)
    pcm_ptr = C.POINTER(C.c_float)
    error_ptr = C.POINTER(C.c_int)

    def bind(name, returns, *args):
        fn = getattr(opus, name)
        fn.restype, fn.argtypes = returns, args
        return fn

    encoder_create = bind('opus_encoder_create', C.c_void_p, C.c_int32, C.c_int, C.c_int, error_ptr)
    decoder_create = bind('opus_decoder_create', C.c_void_p, C.c_int32, C.c_int, error_ptr)
    encoder_destroy = bind('opus_encoder_destroy', None, C.c_void_p)
    decoder_destroy = bind('opus_decoder_destroy', None, C.c_void_p)
    set_ctl = bind('opus_encoder_ctl', C.c_int, C.c_void_p, C.c_int)
    encode = bind('opus_encode_float', C.c_int32, C.c_void_p, pcm_ptr, C.c_int, byte_ptr, C.c_int32)
    decode = bind('opus_decode_float', C.c_int, C.c_void_p, byte_ptr, C.c_int32, pcm_ptr, C.c_int, C.c_int)
    channels = bind('opus_packet_get_nb_channels', C.c_int, byte_ptr)
    samples = bind('opus_packet_get_nb_samples', C.c_int, byte_ptr, C.c_int32, C.c_int32)
    lib_version = bind('opus_get_version_string', C.c_char_p)().decode()

    with ExitStack() as stack:
        sock = stack.enter_context(socket.socket(socket.AF_INET, socket.SOCK_DGRAM))
        sock.bind(('127.0.0.1', 0))
        sock.settimeout(4)
        encoders, decoders = [], []
        for _ in TONES:
            error = C.c_int()
            enc = encoder_create(RATE, 1, {1: 2048, 2: 2049, 3: 2051}[application], C.byref(error))
            assert enc and error.value == 0
            stack.callback(encoder_destroy, enc)
            assert set_ctl(enc, 4002, C.c_int(kbps * 1000)) == 0  # OPUS_SET_BITRATE_REQUEST
            dec = decoder_create(RATE, 1, C.byref(error))
            assert dec and error.value == 0
            stack.callback(decoder_destroy, dec)
            encoders.append(enc)
            decoders.append(dec)
        print(sock.getsockname()[1], flush=True)
        for seq in range(10):
            replies = {}
            for _ in TONES:
                data = sock.recv(4096)
                marker, fmt, ch, seq_in, hz, rate_in, app = V2.unpack_from(data)
                assert (marker, fmt, seq_in, hz, rate_in, app) == (0x82, 2, seq, RATE, kbps, application)
                assert ch < len(TONES) and ch not in replies
                body = (C.c_ubyte * (len(data) - V2.size)).from_buffer_copy(data, V2.size)
                assert channels(body) == 1 and samples(body, len(body), RATE) == SAMPLES
                pcm = (C.c_float * SAMPLES)()
                assert decode(decoders[ch], body, len(body), pcm, SAMPLES, 0) == SAMPLES
                if seq == 5:
                    check_tone(pcm, ch)
                replies[ch] = []
                for offset in range(0, SAMPLES, return_frames):
                    part = (C.c_float * return_frames)(*pcm[offset:offset + return_frames])
                    packet = (C.c_ubyte * 1276)()
                    size = encode(encoders[ch], part, return_frames, packet, len(packet))
                    assert size > 0
                    assert channels(packet) == 1 and samples(packet, size, RATE) == return_frames
                    seq_out = (65533 + (seq * SAMPLES + offset) // return_frames) & 0xffff
                    head = (V1.pack(2, ch, seq_out) if version == 1 else
                            V2.pack(0x82, 2, ch, seq_out, RATE, kbps, application))
                    replies[ch].append(head + bytes(packet[:size]))
            for n in range(SAMPLES // return_frames):
                for ch in reversed(range(len(TONES))):
                    sock.sendto(replies[ch][n], ('127.0.0.1', return_port))
        print(f'{lib_version}: v2 960 samples → v{version} {return_frames} samples, '
              f'{len(TONES)} channels, {kbps} kbit/s/channel, application {application}',
              file=sys.stderr)


if __name__ == '__main__':
    run(*map(int, sys.argv[1:]))
