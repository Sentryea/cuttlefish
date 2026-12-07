// Synchronous AUv2 effects. All Apple ABI types and selectors come from the SDK.
#include <AudioToolbox/AudioToolbox.h>
#include <CoreFoundation/CoreFoundation.h>
#include <math.h>
#include <stdbool.h>
#include <stdlib.h>
#include <string.h>

typedef struct {
    AudioUnit unit;
    bool initialized;
    UInt32 channels, stride, frames;
    Float64 time;
    float *input, *output;
    AudioBufferList *buffers;
} SRUnit;
typedef void (*SRComponent)(void *, UInt32, UInt32, UInt32, const char *);
typedef void (*SRParameter)(void *, UInt32, const char *, float, float, float, float, bool, bool);

static bool supported(AudioComponentDescription d) {
    return d.componentType == kAudioUnitType_Effect &&
        !(d.componentFlags & (kAudioComponentFlag_IsV3AudioUnit | kAudioComponentFlag_RequiresAsyncInstantiation));
}
static void text(CFStringRef value, char *buf, size_t cap) {
    if (!value || !CFStringGetCString(value, buf, cap, kCFStringEncodingUTF8)) buf[0] = 0;
}
OSStatus sr_au_list(void *ctx, SRComponent add) {
    AudioComponentDescription search = { .componentType = kAudioUnitType_Effect };
    AudioComponent comp = NULL;
    while ((comp = AudioComponentFindNext(comp, &search))) {
        AudioComponentDescription d;
        OSStatus status = AudioComponentGetDescription(comp, &d);
        if (status) return status;
        if (!supported(d)) continue;
        CFStringRef cf = NULL; char name[1024] = {};
        if (AudioComponentCopyName(comp, &cf) == noErr && cf) { text(cf, name, sizeof(name)); CFRelease(cf); }
        add(ctx, d.componentType, d.componentSubType, d.componentManufacturer, name);
    }
    return noErr;
}
OSStatus sr_au_new(UInt32 type, UInt32 sub, UInt32 maker, SRUnit **out) {
    AudioComponentDescription d = { type, sub, maker, 0, 0 };
    if (!sub || !maker || type != kAudioUnitType_Effect) return kAudio_ParamError;
    AudioComponent comp = NULL;
    while ((comp = AudioComponentFindNext(comp, &d))) {
        AudioComponentDescription actual;
        if (AudioComponentGetDescription(comp, &actual) || !supported(actual)) continue;
        SRUnit *u = calloc(1, sizeof(*u));
        if (!u) return kAudio_MemFullError;
        OSStatus s = AudioComponentInstanceNew(comp, &u->unit);
        if (s) { free(u); return s; }
        *out = u; return noErr;
    }
    return kAudioUnitErr_InvalidParameter;
}
void sr_au_free(SRUnit *u) {
    if (u->initialized) AudioUnitUninitialize(u->unit);
    AudioComponentInstanceDispose(u->unit);
    free(u->input); free(u->output); free(u->buffers); free(u);
}
OSStatus sr_au_params(SRUnit *u, void *ctx, SRParameter add) {
    UInt32 bytes = 0;
    OSStatus s = AudioUnitGetPropertyInfo(u->unit, kAudioUnitProperty_ParameterList, kAudioUnitScope_Global, 0, &bytes, NULL);
    if (s == kAudioUnitErr_InvalidProperty) return noErr;
    if (s || !bytes) return s;
    if (bytes % sizeof(AudioUnitParameterID) || bytes / sizeof(AudioUnitParameterID) > 16384) return kAudio_ParamError;
    AudioUnitParameterID *ids = malloc(bytes);
    if (!ids) return kAudio_MemFullError;
    s = AudioUnitGetProperty(u->unit, kAudioUnitProperty_ParameterList, kAudioUnitScope_Global, 0, ids, &bytes);
    for (UInt32 i = 0; !s && i < bytes / sizeof(*ids); ++i) {
        AudioUnitParameterInfo p = {}; UInt32 n = sizeof(p); float value;
        s = AudioUnitGetProperty(u->unit, kAudioUnitProperty_ParameterInfo, kAudioUnitScope_Global, ids[i], &p, &n);
        if (s) break;
        if (p.flags & kAudioUnitParameterFlag_IsReadable) {
            char name[1024] = {};
            if (p.flags & kAudioUnitParameterFlag_HasCFNameString) text(p.cfNameString, name, sizeof(name));
            if (!name[0]) memcpy(name, p.name, sizeof(p.name));
            s = AudioUnitGetParameter(u->unit, ids[i], kAudioUnitScope_Global, 0, &value);
            if (!s) add(ctx, ids[i], name, p.minValue, p.maxValue, p.defaultValue, value,
                        p.unit == kAudioUnitParameterUnit_Indexed || p.unit == kAudioUnitParameterUnit_Boolean || p.unit == kAudioUnitParameterUnit_SampleFrames,
                        (p.flags & kAudioUnitParameterFlag_IsWritable) && !(p.flags & kAudioUnitParameterFlag_MeterReadOnly));
        }
        if (p.flags & kAudioUnitParameterFlag_CFNameRelease) {
            if ((p.flags & kAudioUnitParameterFlag_HasCFNameString) && p.cfNameString) CFRelease(p.cfNameString);
            if (p.unit == kAudioUnitParameterUnit_CustomUnit && p.unitName) CFRelease(p.unitName);
        }
    }
    free(ids); return s;
}
static OSStatus pull(void *ctx, AudioUnitRenderActionFlags *flags, const AudioTimeStamp *ts,
                     UInt32 bus, UInt32 frames, AudioBufferList *io) {
    SRUnit *u = ctx;
    (void)flags;
    if (!io || bus != 0 || !ts || !(ts->mFlags & kAudioTimeStampSampleTimeValid) || io->mNumberBuffers != u->channels) return kAudio_ParamError;
    Float64 offset = ts->mSampleTime - u->time;
    if (!(offset >= 0 && offset + frames <= u->frames) || floor(offset) != offset) return kAudioUnitErr_CannotDoInCurrentContext;
    for (UInt32 c = 0; c < u->channels; c++) {
        AudioBuffer *b = &io->mBuffers[c];
        float *src = u->input + (size_t)c*u->stride + (size_t)offset;
        UInt32 bytes = frames * sizeof(float);
        if (b->mData) { if (b->mDataByteSize < bytes) return kAudio_ParamError; memcpy(b->mData, src, bytes); }
        else b->mData = src;
        b->mNumberChannels = 1; b->mDataByteSize = bytes;
    }
    return noErr;
}
OSStatus sr_au_configure(SRUnit *u, UInt32 ch, UInt32 rate, UInt32 frames) {
    if (ch < 1 || ch > 2 || !rate || !frames || frames > UINT32_MAX / sizeof(float)) return kAudio_ParamError;
    AudioStreamBasicDescription fmt = { .mSampleRate = rate, .mFormatID = kAudioFormatLinearPCM,
      .mFormatFlags = kAudioFormatFlagsNativeFloatPacked | kAudioFormatFlagIsNonInterleaved,
      .mBytesPerPacket = 4, .mFramesPerPacket = 1, .mBytesPerFrame = 4, .mChannelsPerFrame = ch, .mBitsPerChannel = 32 };
    AudioUnitScope scopes[] = {kAudioUnitScope_Input, kAudioUnitScope_Output};
    for (size_t i = 0; i < 2; i++) {
        UInt32 n = 0, bytes = sizeof(n);
        OSStatus s = AudioUnitGetProperty(u->unit, kAudioUnitProperty_ElementCount, scopes[i], 0, &n, &bytes);
        if (s || n != 1) return s ? s : kAudioUnitErr_FormatNotSupported;
        s = AudioUnitSetProperty(u->unit, kAudioUnitProperty_StreamFormat, scopes[i], 0, &fmt, sizeof(fmt));
        if (s) return s;
    }
    OSStatus s = AudioUnitSetProperty(u->unit, kAudioUnitProperty_MaximumFramesPerSlice, kAudioUnitScope_Global, 0, &frames, sizeof(frames));
    if (s) return s;
    AURenderCallbackStruct cb = { pull, u };
    s = AudioUnitSetProperty(u->unit, kAudioUnitProperty_SetRenderCallback, kAudioUnitScope_Input, 0, &cb, sizeof(cb));
    if (s) return s;
    u->channels = ch; u->stride = frames;
    u->input = calloc((size_t)ch * frames, sizeof(float)); u->output = calloc((size_t)ch * frames, sizeof(float));
    u->buffers = calloc(1, offsetof(AudioBufferList, mBuffers) + ch * sizeof(AudioBuffer));
    if (!u->input || !u->output || !u->buffers) return kAudio_MemFullError;
    s = AudioUnitInitialize(u->unit); u->initialized = !s; return s;
}
OSStatus sr_au_set(SRUnit *u, UInt32 id, float value) {
    return AudioUnitSetParameter(u->unit, id, kAudioUnitScope_Global, 0, value, 0);
}
OSStatus sr_au_latency(SRUnit *u, Float64 *seconds) {
    UInt32 bytes = sizeof(*seconds);
    OSStatus s = AudioUnitGetProperty(u->unit, kAudioUnitProperty_Latency,
        kAudioUnitScope_Global, 0, seconds, &bytes);
    if (!s && (bytes != sizeof(*seconds) || !isfinite(*seconds) || *seconds < 0))
        return kAudioUnitErr_InvalidPropertyValue;
    return s;
}
OSStatus sr_au_render(SRUnit *u, float *samples, UInt32 n) {
    if (!u->initialized || n > u->stride) return kAudio_ParamError;
    const UInt32 ch = u->channels;
    u->buffers->mNumberBuffers = ch;
    for (UInt32 c = 0; c < ch; c++) {
        float *in = u->input + (size_t)c*u->stride;
        for (UInt32 i = 0; i < n; i++) in[i] = samples[(size_t)i*ch+c];
        u->buffers->mBuffers[c] = (AudioBuffer){ 1, n*sizeof(float), u->output + (size_t)c*u->stride };
    }
    u->frames = n;
    AudioTimeStamp ts = { .mSampleTime = u->time, .mFlags = kAudioTimeStampSampleTimeValid };
    AudioUnitRenderActionFlags flags = 0;
    OSStatus s = AudioUnitRender(u->unit, &flags, &ts, 0, n, u->buffers);
    u->time += n; u->frames = 0;
    if (s) return s;
    if (flags & kAudioUnitRenderAction_OutputIsSilence) { memset(samples, 0, (size_t)n*ch*sizeof(float)); return noErr; }
    if (u->buffers->mNumberBuffers != ch) return kAudio_ParamError;
    for (UInt32 c = 0; c < ch; c++) {
        AudioBuffer b = u->buffers->mBuffers[c];
        if (b.mNumberChannels != 1 || !b.mData || b.mDataByteSize < n*sizeof(float)) return kAudio_ParamError;
        const float *out = b.mData;
        for (UInt32 i = 0; i < n; i++) if (!isfinite(out[i])) return kAudioUnitErr_InvalidPropertyValue;
    }
    for (UInt32 c = 0; c < ch; c++) {
        const float *out = u->buffers->mBuffers[c].mData;
        for (UInt32 i = 0; i < n; i++) samples[(size_t)i*ch+c] = out[i];
    }
    return noErr;
}
