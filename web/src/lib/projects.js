import { useCallback, useEffect, useState } from 'react'
import { getAuthHeaders } from './auth'

async function request(path, options = {}) {
  const response = await fetch(path, {
    ...options,
    headers: {
      ...getAuthHeaders(),
      ...(options.body ? { 'Content-Type': 'application/json' } : {}),
      ...(options.headers || {}),
    },
  })
  const text = await response.text()
  let data = null
  if (text) {
    try {
      data = JSON.parse(text)
    } catch {
      data = null
    }
  }
  if (!response.ok) {
    const error = new Error(data?.message || data?.detail || `HTTP ${response.status}`)
    error.code = data?.code
    error.status = response.status
    error.body = data
    throw error
  }
  return data
}

export const listProjects = () => request('/api/projects')
export const createProject = (payload) =>
  request('/api/projects', { method: 'POST', body: JSON.stringify(payload) })
export const updateProject = (projectId, payload) =>
  request(`/api/projects/${encodeURIComponent(projectId)}`, {
    method: 'PATCH',
    body: JSON.stringify(payload),
  })
export const deleteProject = (projectId) =>
  request(`/api/projects/${encodeURIComponent(projectId)}`, { method: 'DELETE' })

export function projectBaseName(path) {
  const trimmed = String(path || '').trim().replace(/[\\/]+$/, '')
  if (!trimmed) return ''
  const parts = trimmed.split(/[\\/]/)
  return parts[parts.length - 1] || trimmed
}

export function useProjects(identityId) {
  const [projects, setProjects] = useState([])
  const [loading, setLoading] = useState(true)
  const [error, setError] = useState('')

  const reload = useCallback(async () => {
    if (!identityId) {
      setProjects([])
      setLoading(false)
      return
    }
    setLoading(true)
    setError('')
    try {
      const list = await listProjects()
      setProjects(Array.isArray(list) ? list : [])
    } catch (next) {
      setError(next.message)
    } finally {
      setLoading(false)
    }
  }, [identityId])

  useEffect(() => {
    void reload()
  }, [reload])

  return { projects, loading, error, reload, setProjects }
}
