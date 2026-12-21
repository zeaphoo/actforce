import { useCallback, useEffect, useMemo, useState } from 'react'
import {
  AlertTriangle,
  Bot,
  Copy,
  Loader2,
  Pencil,
  Plus,
  RefreshCw,
  Trash2,
} from 'lucide-react'
import { Button } from '../../components/ui/button'
import { Input, Select, Textarea } from '../../components/ui/input'
import { Modal } from '../../components/ui/modal'
import { NumberInput } from '../../components/ui/number-input'
import { ConfirmDialog } from '../../components/ConfirmDialog'
import { toast } from '../../components/Toast'
import { useI18n } from '../../lib/i18n'
import {
  deleteSubagentProfile,
  getSubagentProfiles,
  saveSubagentProfile,
  setSubagentProfileEnabled,
  updateSubagentSettings,
} from '../../lib/api'
import {
  SUBAGENT_THINKING_LEVELS,
  initialProfileForm,
  normalizeProfileForm,
  profileFormErrors,
  profileToForm,
} from '../../lib/subagent.js'
import { cn } from '../../lib/utils'

function Switch({ checked, onChange, disabled, label }) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={label}
      disabled={disabled}
      onClick={() => onChange(!checked)}
      className={cn(
        'relative inline-flex h-5 w-9 shrink-0 items-center rounded-full border transition-colors disabled:opacity-50',
        checked ? 'border-primary bg-primary' : 'border-border bg-surface-2',
      )}
    >
      <span
        className={cn(
          'inline-block h-3.5 w-3.5 rounded-full bg-background shadow-sm transition-transform',
          checked ? 'translate-x-[18px]' : 'translate-x-[2px]',
        )}
      />
    </button>
  )
}

function Badge({ children, className }) {
  return (
    <span
      className={cn(
        'inline-flex items-center rounded border border-border bg-surface-1 px-1.5 py-0.5 text-[10px] text-muted-foreground',
        className,
      )}
    >
      {children}
    </span>
  )
}

function ProfileRow({
  profile,
  busy,
  onToggle,
  onEdit,
  onDuplicate,
  onDelete,
  t,
}) {
  const isBuiltin = profile.scope === 'builtin'
  const tools = Array.isArray(profile.resolvedTools) && profile.resolvedTools.length
    ? profile.resolvedTools
    : (Array.isArray(profile.tools) ? profile.tools : [])
  return (
    <div className="py-3.5 first:pt-0 last:pb-0">
      <div className="flex items-start gap-3">
        <div className="min-w-0 flex-1">
          <div className="flex min-w-0 flex-wrap items-center gap-2">
            <span className="truncate text-[13px] font-medium text-foreground">
              {profile.displayName || profile.name}
            </span>
            <span className="font-mono text-[11px] text-muted-foreground">
              {profile.name}
            </span>
            <Badge className={isBuiltin ? 'border-primary/20 bg-primary/10 text-primary-text' : 'border-border bg-surface-1'}>
              {isBuiltin ? t('subagentSettings.builtin') : t('subagentSettings.custom')}
            </Badge>
            {profile.readOnly ? (
              <Badge className="border-warning/25 bg-warning/10 text-warning">
                {t('subagentSettings.readOnly')}
              </Badge>
            ) : null}
          </div>
          {profile.description ? (
            <p className="mt-1 text-[12px] text-muted-foreground">
              {profile.description}
            </p>
          ) : null}
          <div className="mt-2 flex flex-wrap items-center gap-1.5">
            {profile.model ? (
              <Badge>{t('subagentSettings.model')}: {profile.model}</Badge>
            ) : null}
            {profile.thinking ? (
              <Badge>{t('subagentSettings.thinking')}: {profile.thinking}</Badge>
            ) : null}
            {profile.maxTurns ? (
              <Badge>{t('subagentSettings.maxTurns')}: {profile.maxTurns}</Badge>
            ) : null}
            <Badge>
              {t('subagentSettings.tools')}: {tools.length ? tools.join(', ') : t('subagentSettings.none')}
            </Badge>
          </div>
        </div>
        <div className="flex shrink-0 items-center gap-1.5">
          <Switch
            checked={profile.enabled !== false}
            disabled={busy}
            onChange={(next) => onToggle(profile, next)}
            label={t('subagentSettings.enabled')}
          />
          {!isBuiltin ? (
            <Button
              type="button"
              variant="ghost"
              size="icon-sm"
              title={t('common.edit')}
              aria-label={t('common.edit')}
              onClick={() => onEdit(profile)}
            >
              <Pencil className="h-3.5 w-3.5" />
            </Button>
          ) : null}
          <Button
            type="button"
            variant="ghost"
            size="icon-sm"
            title={t('subagentSettings.duplicate')}
            aria-label={t('subagentSettings.duplicate')}
            onClick={() => onDuplicate(profile)}
          >
            <Copy className="h-3.5 w-3.5" />
          </Button>
          {!isBuiltin ? (
            <Button
              type="button"
              variant="ghost"
              size="icon-sm"
              title={t('common.delete')}
              aria-label={t('common.delete')}
              onClick={() => onDelete(profile)}
            >
              <Trash2 className="h-3.5 w-3.5 text-destructive" />
            </Button>
          ) : null}
        </div>
      </div>
    </div>
  )
}

export default function SubagentsPage() {
  const { t } = useI18n()
  const [profiles, setProfiles] = useState([])
  const [builtInEnabled, setBuiltInEnabled] = useState(true)
  const [maxConcurrent, setMaxConcurrent] = useState(10)
  const [maxMaxConcurrent, setMaxMaxConcurrent] = useState(32)
  const [loading, setLoading] = useState(true)
  const [error, setError] = useState('')
  const [savingSettings, setSavingSettings] = useState(false)
  const [togglingName, setTogglingName] = useState('')
  const [deleteTarget, setDeleteTarget] = useState(null)
  const [editor, setEditor] = useState(null)
  const [formErrors, setFormErrors] = useState([])
  const [formError, setFormError] = useState('')
  const [savingProfile, setSavingProfile] = useState(false)

  const applyState = useCallback((response) => {
    setProfiles(Array.isArray(response?.profiles) ? response.profiles : [])
    setBuiltInEnabled(response?.builtInEnabled !== false)
    setMaxConcurrent(Number(response?.maxConcurrent ?? 10))
    setMaxMaxConcurrent(Number(response?.maxMaxConcurrent ?? 32))
  }, [])

  const load = useCallback(async () => {
    setLoading(true)
    setError('')
    try {
      const response = await getSubagentProfiles()
      applyState(response)
    } catch (next) {
      setError(next?.message || t('subagentSettings.loadFailed'))
    } finally {
      setLoading(false)
    }
  }, [applyState, t])

  useEffect(() => {
    void load()
  }, [load])

  const saveSettings = async () => {
    const value = Number(maxConcurrent)
    if (!Number.isInteger(value) || value < 1 || value > maxMaxConcurrent) {
      toast.error(t('subagentSettings.maxConcurrentInvalid', { max: maxMaxConcurrent }))
      return
    }
    setSavingSettings(true)
    try {
      const response = await updateSubagentSettings({
        maxConcurrent: value,
        builtInEnabled,
      })
      applyState(response)
      toast.success(t('subagentSettings.settingsSaved'))
    } catch (next) {
      toast.error(next?.message || t('subagentSettings.saveFailed'))
    } finally {
      setSavingSettings(false)
    }
  }

  const toggleProfile = async (profile, enabled) => {
    setTogglingName(profile.name)
    try {
      await setSubagentProfileEnabled(profile.name, enabled)
      await load()
    } catch (next) {
      toast.error(next?.message || t('subagentSettings.toggleFailed'))
    } finally {
      setTogglingName('')
    }
  }

  const openNew = () => {
    setEditor({
      isNew: true,
      originalName: null,
      form: initialProfileForm({ enabled: true }),
    })
    setFormErrors([])
    setFormError('')
  }

  const openEdit = (profile) => {
    setEditor({
      isNew: false,
      originalName: profile.name,
      form: profileToForm(profile),
    })
    setFormErrors([])
    setFormError('')
  }

  const openDuplicate = (profile) => {
    const base = profileToForm(profile)
    setEditor({
      isNew: true,
      originalName: null,
      form: {
        ...base,
        name: `${profile.name}-copy`,
        displayName: `${profile.displayName || profile.name} ${t('subagentSettings.copySuffix')}`,
        scope: 'custom',
        enabled: true,
      },
    })
    setFormErrors([])
    setFormError('')
  }

  const closeEditor = () => {
    if (savingProfile) return
    setEditor(null)
    setFormErrors([])
    setFormError('')
  }

  const updateField = (field, value) => {
    setEditor((current) => (
      current ? { ...current, form: { ...current.form, [field]: value } } : current
    ))
  }

  const saveProfile = async () => {
    if (!editor) return
    const errors = profileFormErrors(editor.form)
    if (errors.length) {
      setFormErrors(errors)
      setFormError('')
      return
    }
    setSavingProfile(true)
    setFormErrors([])
    setFormError('')
    try {
      const payload = normalizeProfileForm(editor.form)
      await saveSubagentProfile(payload)
      await load()
      setEditor(null)
      toast.success(t('subagentSettings.saved'))
    } catch (next) {
      setFormError(next?.message || t('subagentSettings.saveFailed'))
    } finally {
      setSavingProfile(false)
    }
  }

  const removeProfile = async () => {
    if (!deleteTarget) return
    try {
      await deleteSubagentProfile(deleteTarget.name)
      await load()
      toast.success(t('subagentSettings.deleted'))
    } catch (next) {
      toast.error(next?.message || t('subagentSettings.deleteFailed'))
    }
  }

  const sortedProfiles = useMemo(() => profiles, [profiles])
  const form = editor?.form

  return (
    <div className="mx-auto w-full max-w-3xl p-6 sm:p-8">
      <div className="mb-6 flex items-start gap-3">
        <div className="min-w-0 flex-1">
          <h1 className="text-xl font-semibold tracking-[-0.02em]">{t('settings.subagents')}</h1>
          <p className="mt-1 text-[13px] text-muted-foreground">
            {t('settings.subagentsDesc')}
          </p>
        </div>
        <Button variant="ghost" size="icon-sm" title={t('common.reload')} onClick={() => void load()}>
          {loading ? <Loader2 className="h-4 w-4 animate-spin" /> : <RefreshCw className="h-4 w-4" />}
        </Button>
      </div>

      {error ? (
        <div className="mb-3 rounded-lg border border-destructive/20 bg-destructive/5 px-3 py-2 text-[12px] text-destructive">
          {error}
        </div>
      ) : null}

      <section className="mb-5 rounded-xl border border-border bg-card p-5">
        <div className="mb-3 flex items-center gap-2">
          <Bot className="h-4 w-4 text-muted-foreground" />
          <h2 className="text-[13px] font-semibold">{t('subagentSettings.runtimeSection')}</h2>
        </div>
        <div className="grid gap-4 sm:grid-cols-2">
          <label className="block">
            <span className="mb-1.5 block text-[12px] font-medium text-muted-foreground">
              {t('subagentSettings.maxConcurrent')}
            </span>
            <NumberInput
              value={maxConcurrent}
              onChange={setMaxConcurrent}
              min={1}
              max={maxMaxConcurrent}
              className="h-9 py-0 text-[13px]"
            />
            <span className="mt-1 block text-[11px] text-muted-foreground">
              {t('subagentSettings.maxConcurrentHint', { max: maxMaxConcurrent })}
            </span>
          </label>
          <div className="flex items-start justify-between gap-3 rounded-lg border border-border bg-surface-1 px-3 py-2.5">
            <div className="min-w-0">
              <div className="text-[12px] font-medium text-foreground">
                {t('subagentSettings.builtInEnabled')}
              </div>
              <div className="mt-0.5 text-[11px] text-muted-foreground">
                {t('subagentSettings.builtInEnabledHint')}
              </div>
            </div>
            <Switch
              checked={builtInEnabled}
              onChange={setBuiltInEnabled}
              label={t('subagentSettings.builtInEnabled')}
            />
          </div>
        </div>
        <div className="mt-4 flex justify-end">
          <Button type="button" size="sm" disabled={savingSettings} onClick={() => void saveSettings()}>
            {savingSettings ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : null}
            {savingSettings ? t('common.saving') : t('subagentSettings.saveSettings')}
          </Button>
        </div>
      </section>

      <section className="rounded-xl border border-border bg-card p-5">
        <div className="mb-3 flex items-center justify-between gap-2">
          <h2 className="text-[13px] font-semibold">{t('subagentSettings.profiles')}</h2>
          <Button type="button" size="sm" variant="secondary" onClick={openNew}>
            <Plus className="h-3.5 w-3.5" />
            {t('subagentSettings.newProfile')}
          </Button>
        </div>
        {loading && sortedProfiles.length === 0 ? (
          <div className="flex items-center gap-2 py-6 text-[12px] text-muted-foreground">
            <Loader2 className="h-3.5 w-3.5 animate-spin" />
            {t('common.loading')}
          </div>
        ) : sortedProfiles.length === 0 ? (
          <div className="py-6 text-center text-[12px] text-muted-foreground">
            {t('subagentSettings.empty')}
          </div>
        ) : (
          <div className="divide-y divide-border/60">
            {sortedProfiles.map((profile) => (
              <ProfileRow
                key={profile.name}
                profile={profile}
                busy={togglingName === profile.name}
                onToggle={(target, next) => void toggleProfile(target, next)}
                onEdit={openEdit}
                onDuplicate={openDuplicate}
                onDelete={setDeleteTarget}
                t={t}
              />
            ))}
          </div>
        )}
      </section>

      <Modal
        open={Boolean(editor)}
        onClose={closeEditor}
        title={editor?.isNew ? t('subagentSettings.createProfile') : t('subagentSettings.editProfile')}
        description={editor?.isNew ? t('subagentSettings.createDesc') : editor?.originalName}
        width="max-w-2xl"
        closeLabel={t('common.close')}
        footer={(
          <>
            <Button type="button" size="sm" variant="secondary" onClick={closeEditor} disabled={savingProfile}>
              {t('common.cancel')}
            </Button>
            <Button type="button" size="sm" onClick={() => void saveProfile()} disabled={savingProfile}>
              {savingProfile ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : null}
              {savingProfile ? t('common.saving') : t('common.save')}
            </Button>
          </>
        )}
      >
        {form ? (
          <div className="max-h-[65vh] space-y-3 overflow-y-auto pr-1">
            {formErrors.length || formError ? (
              <div className="flex items-start gap-2 rounded-lg border border-destructive/20 bg-destructive/5 px-3 py-2 text-[12px] text-destructive">
                <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
                <div className="min-w-0 flex-1 space-y-0.5">
                  {formError ? <div>{formError}</div> : null}
                  {formErrors.map((code) => (
                    <div key={code}>{t(`subagentSettings.errors.${code}`)}</div>
                  ))}
                </div>
              </div>
            ) : null}
            <div className="grid gap-3 sm:grid-cols-2">
              <label className="block">
                <span className="mb-1.5 block text-[12px] font-medium text-muted-foreground">
                  {t('subagentSettings.name')}
                </span>
                <Input
                  value={form.name}
                  onChange={(event) => updateField('name', event.target.value)}
                  disabled={!editor?.isNew}
                  placeholder="review"
                />
                <span className="mt-1 block text-[11px] text-muted-foreground">
                  {t('subagentSettings.nameHint')}
                </span>
              </label>
              <label className="block">
                <span className="mb-1.5 block text-[12px] font-medium text-muted-foreground">
                  {t('subagentSettings.displayName')}
                </span>
                <Input
                  value={form.displayName}
                  onChange={(event) => updateField('displayName', event.target.value)}
                  placeholder={t('subagentSettings.displayNamePlaceholder')}
                />
              </label>
            </div>
            <label className="block">
              <span className="mb-1.5 block text-[12px] font-medium text-muted-foreground">
                {t('subagentSettings.description')}
              </span>
              <Input
                value={form.description}
                onChange={(event) => updateField('description', event.target.value)}
              />
            </label>
            <label className="block">
              <span className="mb-1.5 block text-[12px] font-medium text-muted-foreground">
                {t('subagentSettings.systemPrompt')}
              </span>
              <Textarea
                rows={4}
                value={form.systemPrompt}
                onChange={(event) => updateField('systemPrompt', event.target.value)}
              />
            </label>
            <div className="grid gap-3 sm:grid-cols-2">
              <label className="block">
                <span className="mb-1.5 block text-[12px] font-medium text-muted-foreground">
                  {t('subagentSettings.tools')}
                </span>
                <Input
                  value={form.tools}
                  onChange={(event) => updateField('tools', event.target.value)}
                  placeholder="read, grep, find, ls"
                />
                <span className="mt-1 block text-[11px] text-muted-foreground">
                  {t('subagentSettings.toolsHint')}
                </span>
              </label>
              <label className="block">
                <span className="mb-1.5 block text-[12px] font-medium text-muted-foreground">
                  {t('subagentSettings.disallowedTools')}
                </span>
                <Input
                  value={form.disallowedTools}
                  onChange={(event) => updateField('disallowedTools', event.target.value)}
                  placeholder="bash, write"
                />
              </label>
            </div>
            <div className="grid gap-3 sm:grid-cols-3">
              <label className="block">
                <span className="mb-1.5 block text-[12px] font-medium text-muted-foreground">
                  {t('subagentSettings.model')}
                </span>
                <Input
                  value={form.model}
                  onChange={(event) => updateField('model', event.target.value)}
                  placeholder="provider/model"
                />
              </label>
              <label className="block">
                <span className="mb-1.5 block text-[12px] font-medium text-muted-foreground">
                  {t('subagentSettings.thinking')}
                </span>
                <Select
                  value={form.thinking}
                  onChange={(event) => updateField('thinking', event.target.value)}
                >
                  <option value="">{t('subagentSettings.thinkingInherit')}</option>
                  {SUBAGENT_THINKING_LEVELS.map((level) => (
                    <option key={level} value={level}>{level}</option>
                  ))}
                </Select>
              </label>
              <label className="block">
                <span className="mb-1.5 block text-[12px] font-medium text-muted-foreground">
                  {t('subagentSettings.maxTurns')}
                </span>
                <Input
                  type="number"
                  min={1}
                  value={form.maxTurns}
                  onChange={(event) => updateField('maxTurns', event.target.value)}
                  placeholder={t('common.optional')}
                />
              </label>
            </div>
            <div className="flex flex-wrap items-center gap-5 pt-1">
              <label className="inline-flex items-center gap-2 text-[12px] text-foreground">
                <input
                  type="checkbox"
                  checked={Boolean(form.readOnly)}
                  onChange={(event) => updateField('readOnly', event.target.checked)}
                  className="h-3.5 w-3.5 rounded border-border"
                />
                {t('subagentSettings.readOnly')}
              </label>
              <label className="inline-flex items-center gap-2 text-[12px] text-foreground">
                <input
                  type="checkbox"
                  checked={form.enabled !== false}
                  onChange={(event) => updateField('enabled', event.target.checked)}
                  className="h-3.5 w-3.5 rounded border-border"
                />
                {t('subagentSettings.enabled')}
              </label>
            </div>
            <p className="text-[11px] text-muted-foreground">
              {t('subagentSettings.readOnlyHint')}
            </p>
          </div>
        ) : null}
      </Modal>

      <ConfirmDialog
        isOpen={Boolean(deleteTarget)}
        onClose={() => setDeleteTarget(null)}
        onConfirm={() => void removeProfile()}
        title={t('subagentSettings.deleteProfile')}
        message={t('subagentSettings.deleteConfirm', { name: deleteTarget?.name || '' })}
        confirmText={t('common.delete')}
        cancelText={t('common.cancel')}
      />
    </div>
  )
}
