import { useMemo, useState } from 'react'
import { Folder, Loader2, Pencil, Plus, RefreshCw, Trash2 } from 'lucide-react'
import { Button } from '../../components/ui/button'
import { Input } from '../../components/ui/input'
import { Modal } from '../../components/ui/modal'
import { ConfirmDialog } from '../../components/ConfirmDialog'
import { DirectoryPicker } from '../../components/DirectoryPicker'
import { useAuth } from '../../lib/AuthContext'
import { useI18n } from '../../lib/i18n'
import { useProjects, createProject, updateProject, deleteProject, projectBaseName } from '../../lib/projects'
import { toast } from '../../components/Toast'

function formatTime(value) {
  if (!value) return ''
  const date = new Date(value)
  if (Number.isNaN(date.getTime())) return ''
  return date.toLocaleString()
}

const EMPTY_FORM = { id: null, name: '', rootDir: '' }

export default function ProjectsPage() {
  const { t } = useI18n()
  const { identityId } = useAuth()
  const { projects, loading, error, reload } = useProjects(identityId)
  const [modalOpen, setModalOpen] = useState(false)
  const [form, setForm] = useState(EMPTY_FORM)
  const [pickerOpen, setPickerOpen] = useState(false)
  const [pickerMode, setPickerMode] = useState('edit')
  const [pickerError, setPickerError] = useState(null)
  const [saving, setSaving] = useState(false)
  const [deleteTarget, setDeleteTarget] = useState(null)

  const editing = useMemo(
    () => projects.find((project) => project.id === form.id) || null,
    [projects, form.id],
  )

  function openCreate() {
    setForm(EMPTY_FORM)
    setPickerError(null)
    setPickerMode('create')
    setPickerOpen(true)
  }

  function openEdit(project) {
    setForm({ id: project.id, name: project.name || '', rootDir: project.root_dir || '' })
    setModalOpen(true)
  }

  async function handleDirectorySelected(path) {
    if (pickerMode === 'create') {
      if (saving) return
      setSaving(true)
      setPickerError(null)
      try {
        await createProject({ root_dir: path })
        setPickerOpen(false)
        toast.success(t('projects.created'))
        await reload()
      } catch (next) {
        setPickerError(next.message)
        toast.error(next.message)
      } finally {
        setSaving(false)
      }
      return
    }
    setForm((current) => {
      const oldBase = projectBaseName(current.rootDir)
      const nextBase = projectBaseName(path)
      const name = current.name.trim()
      const shouldAutoName = !name || name === oldBase
      return {
        ...current,
        rootDir: path,
        name: shouldAutoName ? nextBase : current.name,
      }
    })
    setPickerError(null)
    setPickerOpen(false)
  }

  async function save() {
    if (saving) return
    if (!form.rootDir.trim()) {
      toast.error(t('projects.rootRequired'))
      return
    }
    setSaving(true)
    try {
      const payload = {
        root_dir: form.rootDir.trim(),
        name: form.name.trim() || undefined,
      }
      if (form.id) {
        await updateProject(form.id, payload)
        toast.success(t('projects.updated'))
      } else {
        await createProject(payload)
        toast.success(t('projects.created'))
      }
      setModalOpen(false)
      setForm(EMPTY_FORM)
      await reload()
    } catch (next) {
      toast.error(next.message)
    } finally {
      setSaving(false)
    }
  }

  async function removeProject() {
    if (!deleteTarget) return
    try {
      await deleteProject(deleteTarget.id)
      toast.success(t('projects.deleted'))
      await reload()
    } catch (next) {
      toast.error(next.message)
    }
  }

  return (
    <div className="mx-auto w-full max-w-3xl p-6 sm:p-8">
      <div className="mb-6 flex items-start gap-3">
        <div className="min-w-0 flex-1">
          <h1 className="text-xl font-semibold tracking-[-0.02em]">{t('settings.projects')}</h1>
          <p className="mt-1 text-[13px] text-muted-foreground">{t('settings.projectsDesc')}</p>
        </div>
        <span className="flex shrink-0 items-center gap-1.5">
          <Button
            variant="ghost"
            size="icon-sm"
            title={t('common.reload')}
            onClick={() => void reload()}
            disabled={loading}
          >
            {loading ? <Loader2 className="h-4 w-4 animate-spin" /> : <RefreshCw className="h-4 w-4" />}
          </Button>
          <Button size="sm" onClick={openCreate}>
            <Plus className="h-3.5 w-3.5" />
            {t('projects.newProject')}
          </Button>
        </span>
      </div>

      <p className="mb-4 rounded-lg border border-border bg-surface-1/60 px-3 py-2 text-[12px] leading-5 text-muted-foreground">
        {t('projects.rootHint')}
      </p>

      {error ? <div className="mb-3 text-[12px] text-danger">{error}</div> : null}

      <div className="rounded-xl border border-border bg-card p-5">
        {loading && !projects.length ? (
          <div className="flex items-center gap-2 text-[12px] text-muted-foreground">
            <Loader2 className="h-3.5 w-3.5 animate-spin" />
            {t('common.loading')}
          </div>
        ) : projects.length ? (
          <div className="divide-y divide-border/50">
            {projects.map((project) => (
              <div key={project.id} className="flex items-start gap-3 py-3 first:pt-0 last:pb-0">
                <span className="mt-0.5 grid h-8 w-8 shrink-0 place-items-center rounded-md bg-surface-2 text-muted-foreground">
                  <Folder className="h-4 w-4" />
                </span>
                <div className="min-w-0 flex-1">
                  <div className="flex items-center gap-2">
                    <span className="truncate text-[13px] font-medium text-foreground">
                      {project.name}
                    </span>
                    {project.is_default ? (
                      <span className="rounded-sm bg-primary/10 px-1.5 py-0.5 text-[10px] font-medium text-primary-text">
                        {t('projects.defaultBadge')}
                      </span>
                    ) : null}
                  </div>
                  <div className="mt-0.5 break-all font-mono text-[11px] text-muted-foreground">
                    {project.root_dir}
                  </div>
                  {project.updated_at ? (
                    <div className="mt-0.5 text-[10px] text-muted-foreground/80">
                      {formatTime(project.updated_at)}
                    </div>
                  ) : null}
                </div>
                <div className="flex shrink-0 items-center gap-1">
                  <Button
                    variant="ghost"
                    size="icon-sm"
                    title={t('common.edit')}
                    onClick={() => openEdit(project)}
                  >
                    <Pencil className="h-3.5 w-3.5" />
                  </Button>
                  {!project.is_default ? (
                    <Button
                      variant="ghost"
                      size="icon-sm"
                      title={t('common.delete')}
                      onClick={() => setDeleteTarget(project)}
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                    </Button>
                  ) : null}
                </div>
              </div>
            ))}
          </div>
        ) : (
          <p className="text-[12px] text-muted-foreground">{t('projects.empty')}</p>
        )}
      </div>

      <Modal
        open={modalOpen}
        onClose={() => {
          if (!saving) setModalOpen(false)
        }}
        title={t('projects.editProject')}
        width="max-w-lg"
        footer={
          <>
            <Button
              variant="secondary"
              onClick={() => setModalOpen(false)}
              disabled={saving}
            >
              {t('common.cancel')}
            </Button>
            <Button onClick={() => void save()} disabled={saving}>
              {saving ? <Loader2 className="h-4 w-4 animate-spin" /> : null}
              {t('common.save')}
            </Button>
          </>
        }
      >
        <div className="space-y-4">
          <p className="rounded-md bg-surface-2/60 px-2.5 py-2 text-[11px] leading-4 text-muted-foreground">
            {t('projects.rootHint')}
          </p>
          <label className="block">
            <span className="text-[12px] font-medium text-foreground">{t('projects.name')}</span>
            <Input
              className="mt-1"
              placeholder={projectBaseName(form.rootDir) || t('projects.namePlaceholder')}
              value={form.name}
              onChange={(event) => setForm((current) => ({ ...current, name: event.target.value }))}
            />
            <p className="mt-1 text-[11px] text-muted-foreground">{t('projects.nameHint')}</p>
          </label>
          <div>
            <span className="text-[12px] font-medium text-foreground">{t('projects.rootDir')}</span>
            <div className="mt-1 flex items-center gap-2">
              <Input
                className="font-mono text-[12px]"
                placeholder="/path/to/project"
                value={form.rootDir}
                onChange={(event) =>
                  setForm((current) => ({ ...current, rootDir: event.target.value }))
                }
              />
              <Button
                variant="secondary"
                size="sm"
                onClick={() => {
                  setPickerError(null)
                  setPickerMode('edit')
                  setPickerOpen(true)
                }}
              >
                <Folder className="h-3.5 w-3.5" />
                {t('projects.chooseDirectory')}
              </Button>
            </div>
            <p className="mt-1 text-[11px] text-muted-foreground">
              {t('projects.rootDirHint')}
            </p>
          </div>
          {editing?.is_default ? (
            <p className="text-[11px] text-muted-foreground">{t('projects.defaultHint')}</p>
          ) : null}
        </div>
      </Modal>

      {pickerOpen ? (
        <DirectoryPicker
          initialPath={form.rootDir || undefined}
          busy={saving}
          error={pickerError}
          onCancel={() => {
            if (saving) return
            setPickerOpen(false)
            setPickerError(null)
          }}
          onSelect={handleDirectorySelected}
        />
      ) : null}

      <ConfirmDialog
        isOpen={Boolean(deleteTarget)}
        onClose={() => setDeleteTarget(null)}
        onConfirm={() => void removeProject()}
        title={t('projects.deleteProject')}
        message={t('projects.deleteConfirm').replace(
          '{{name}}',
          deleteTarget?.name || deleteTarget?.root_dir || '',
        )}
        confirmText={t('common.delete')}
        cancelText={t('common.cancel')}
      />
    </div>
  )
}
