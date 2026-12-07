import type { ReactNode } from 'react'

export function SettingRow({ title, description, children }: { title: string; description?: string; children: ReactNode }) {
  return <div className="setting-row"><div className="setting-label"><span>{title}</span>{description && <small>{description}</small>}</div><div className="setting-value">{children}</div></div>
}
export function SettingGroup({ title, children }: { title: string; children: ReactNode }) {
  return <section className="settings-group"><h2>{title}</h2><div className="group-list settings-list">{children}</div></section>
}
