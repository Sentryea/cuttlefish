import { useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { FolderOpen, X } from 'lucide-react'
import { t } from './i18n'
import { ChoiceSelect } from './ChoiceSelect'
import { ValueControl } from './controls'
import { desktop } from './engine'
import type { VoiceChangerConfig } from './protocol'

type FileKind = 'rvc-model' | 'rvc-index' | 'rvc-script' | 'rvc-python'

function PathField({
  label,
  value,
  placeholder,
  kind,
  disabled,
  commit,
}: {
  label: string
  value: string
  placeholder: string
  kind?: FileKind
  disabled: boolean
  commit: (next: string) => Promise<unknown>
}) {
  const [draft, setDraft] = useState<string | null>(null)
  const displayed = draft ?? value

  const submit = async () => {
    if (draft === null) return
    const next = draft.trim()
    setDraft(null)
    if (next !== value) await commit(next)
  }

  const pick = async () => {
    if (!desktop || !kind) return
    try {
      const selected = await invoke<string | null>('choose_file', {
        kind,
        directory: value || null,
      })
      if (selected) {
        setDraft(null)
        if (selected !== value) await commit(selected)
      }
    } catch {
      // Errors from native picker are non-fatal; user can still type the path.
    }
  }

  return (
    <div className="form-field rvc-path-field">
      <label>{label}</label>
      <div className="rvc-path-row">
        <input
          type="text"
          aria-label={label}
          placeholder={placeholder}
          disabled={disabled}
          value={displayed}
          title={displayed || placeholder}
          onChange={e => setDraft(e.target.value)}
          onBlur={() => void submit()}
          onKeyDown={e => {
            if (e.key === 'Enter') e.currentTarget.blur()
            if (e.key === 'Escape') {
              setDraft(null)
              e.currentTarget.blur()
            }
          }}
        />
        {kind && desktop && (
          <button
            type="button"
            className="icon-button"
            title={t("选择文件")}
            aria-label={t("选择{label}", { label })}
            disabled={disabled}
            onMouseDown={e => e.preventDefault()}
            onClick={() => void pick()}
          >
            <FolderOpen size={13} />
          </button>
        )}
        {!!value && (
          <button
            type="button"
            className="icon-button"
            title={t("清空")}
            aria-label={t("清空{label}", { label })}
            disabled={disabled}
            onMouseDown={e => e.preventDefault()}
            onClick={() => {
              setDraft(null)
              void commit('')
            }}
          >
            <X size={13} />
          </button>
        )}
      </div>
    </div>
  )
}

export function VoiceChangerControls({
  config,
  disabled,
  apply,
}: {
  config: VoiceChangerConfig
  disabled: boolean
  apply: (next: VoiceChangerConfig) => Promise<unknown>
}) {
  const patch = (changes: Partial<VoiceChangerConfig>) => apply({ ...config, ...changes })

  return (
    <div className="rvc-controls">
      <section className="node-section">
        <h3>{t("音色与变声")}</h3>
        <ValueControl
          label={t("音调偏移")}
          unit={t("半音")}
          min={-24}
          max={24}
          step={0.5}
          value={config.pitch_semitones}
          disabled={disabled}
          commit={pitch_semitones => patch({ pitch_semitones })}
        />
        <ValueControl
          label={t("共振峰偏移")}
          min={-2}
          max={2}
          step={0.05}
          value={config.formant_shift}
          disabled={disabled}
          commit={formant_shift => patch({ formant_shift })}
        />
        <ValueControl
          label={t("特征索引比例")}
          unit="%"
          min={0}
          max={100}
          step={1}
          value={Number((config.index_rate * 100).toFixed(2))}
          disabled={disabled}
          commit={v => patch({ index_rate: v / 100 })}
        />
        <ValueControl
          label={t("音量包络融合")}
          unit="%"
          min={0}
          max={100}
          step={1}
          value={Number((config.rms_mix_rate * 100).toFixed(2))}
          disabled={disabled}
          commit={v => patch({ rms_mix_rate: v / 100 })}
        />
        <ValueControl
          label={t("清辅音保护")}
          unit="%"
          min={0}
          max={50}
          step={1}
          value={Number((config.protect * 100).toFixed(2))}
          disabled={disabled}
          commit={v => patch({ protect: v / 100 })}
        />
        <ValueControl
          label={t("湿声比例")}
          unit="%"
          min={0}
          max={100}
          step={1}
          value={Number((config.mix * 100).toFixed(2))}
          disabled={disabled}
          commit={v => patch({ mix: v / 100 })}
        />
      </section>

      <section className="node-section">
        <h3>{t("模型与推理")}</h3>
        <PathField
          label={t("RVC 模型文件")}
          value={config.model_path}
          placeholder={t("留空使用内置 DSP 变声预览 (.pth / .onnx)")}
          kind="rvc-model"
          disabled={disabled}
          commit={model_path => patch({ model_path })}
        />
        <PathField
          label={t("特征索引 (.index)")}
          value={config.index_path}
          placeholder={t("可选 Faiss 索引文件")}
          kind="rvc-index"
          disabled={disabled}
          commit={index_path => patch({ index_path })}
        />
        <label className="form-field">
          {t("推理设备")}
          <ChoiceSelect<VoiceChangerConfig['device']>
            label={t("推理设备")}
            value={config.device}
            disabled={disabled}
            onChange={device => void patch({ device })}
            options={[
              { value: 'auto', label: t("自动选择") },
              { value: 'cuda', label: 'CUDA (NVIDIA)' },
              { value: 'dml', label: 'DirectML (Windows GPU)' },
              { value: 'mps', label: 'Apple MPS' },
              { value: 'cpu', label: 'CPU' },
            ]}
          />
        </label>
        <label className="form-field">
          {t("基频算法 (F0)")}
          <ChoiceSelect<VoiceChangerConfig['f0_method']>
            label={t("基频算法 (F0)")}
            value={config.f0_method}
            disabled={disabled}
            onChange={f0_method => void patch({ f0_method })}
            options={[
              { value: 'rmvpe', label: t("RMVPE · 均衡推荐") },
              { value: 'fcpe', label: t("FCPE · 极低延迟") },
              { value: 'harvest', label: t("Harvest · 高精度") },
              { value: 'pm', label: t("PM · 轻量 CPU") },
            ]}
          />
        </label>
      </section>

      <details className="rvc-advanced">
        <summary>{t("Sidecar 进程与低延迟缓冲")}</summary>
        <div className="rvc-advanced-body">
          <label className="form-field">
            {t("Sidecar 运行模式")}
            <ChoiceSelect<VoiceChangerConfig['sidecar_mode']>
              label={t("Sidecar 运行模式")}
              value={config.sidecar_mode}
              disabled={disabled}
              onChange={sidecar_mode => void patch({ sidecar_mode })}
              options={[
                { value: 'managed', label: t("托管本地 Sidecar 进程") },
                { value: 'external', label: t("连接外部常驻 Sidecar") },
              ]}
            />
          </label>
          {config.sidecar_mode === 'external' ? (
            <PathField
              label={t("外部 Sidecar 地址")}
              value={config.external_address}
              placeholder="127.0.0.1:18765"
              disabled={disabled}
              commit={external_address => patch({ external_address: external_address || '127.0.0.1:18765' })}
            />
          ) : (
            <>
              <PathField
                label={t("Python 路径")}
                value={config.python_path}
                placeholder={t("默认使用系统 PATH 中的 python")}
                kind="rvc-python"
                disabled={disabled}
                commit={python_path => patch({ python_path })}
              />
              <PathField
                label={t("Sidecar 脚本")}
                value={config.sidecar_script}
                placeholder={t("默认使用内置 sidecar/rvc/rvc_sidecar.py")}
                kind="rvc-script"
                disabled={disabled}
                commit={sidecar_script => patch({ sidecar_script })}
              />
            </>
          )}
          <ValueControl
            label={t("推理切片长度")}
            unit="ms"
            min={40}
            max={500}
            step={10}
            value={config.block_ms}
            disabled={disabled}
            commit={block_ms =>
              patch({
                block_ms,
                crossfade_ms: Math.min(config.crossfade_ms, block_ms),
              })
            }
          />
          <ValueControl
            label={t("SOLA 淡入淡出")}
            unit="ms"
            min={10}
            max={Math.min(150, config.block_ms)}
            step={5}
            value={config.crossfade_ms}
            disabled={disabled}
            commit={crossfade_ms => patch({ crossfade_ms })}
          />
          <ValueControl
            label={t("上下文历史")}
            unit="ms"
            min={100}
            max={2000}
            step={50}
            value={config.extra_context_ms}
            disabled={disabled}
            commit={extra_context_ms => patch({ extra_context_ms })}
          />
          <ValueControl
            label={t("静音门限 (VAD)")}
            unit="dB"
            min={-80}
            max={0}
            step={1}
            value={config.vad_threshold_db}
            disabled={disabled}
            commit={vad_threshold_db => patch({ vad_threshold_db })}
          />
          <p className="help-text">
            {t("Sidecar 在独立进程中运行，启动或推理抖动不会阻塞实时混音线程。")}
          </p>
        </div>
      </details>
    </div>
  )
}
