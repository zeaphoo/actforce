import { Suspense, lazy, useEffect, useRef } from 'react'
import { BrowserRouter, Navigate, Route, Routes, useLocation, useNavigate, useParams } from 'react-router-dom'
import { AlertTriangle, Loader2 } from 'lucide-react'
import { TopBar } from './shell/TopBar'
import LoginPage from './pages/LoginPage'
import DesktopLoginPage from './pages/DesktopLoginPage'
import ChatPage from './pages/ChatPage'
import FilesPage from './pages/FilesPage'
import SettingsLayout from './pages/settings/SettingsLayout'
import ProfilePage from './pages/settings/ProfilePage'
import PreferencesPage from './pages/settings/PreferencesPage'
import ConnectorsPage from './pages/settings/ConnectorsPage'
import ProjectsPage from './pages/settings/ProjectsPage'
import SubagentsPage from './pages/settings/SubagentsPage'
import DebugPage from './pages/settings/DebugPage'
import { StatePage } from './components/StatePage'
import { ErrorBoundary } from './components/ErrorBoundary'
import { ToastContainer } from './components/Toast'
import { Button } from './components/ui/button'
import { AppConfigProvider, useAppConfig } from './lib/AppConfigContext'
import { AuthProvider, useAuth } from './lib/AuthContext'
import { EntitlementsProvider, useEntitlements } from './lib/EntitlementsContext'
import { I18nProvider, useI18n } from './lib/i18n'
import { ThemeProvider } from './lib/theme'
import { ExtensionsProvider, useExtensions } from './lib/extensions'
import { InferenceHealthProvider } from './lib/inferenceHealth'
import { requestStaleModelRefresh } from './lib/models/model-refresh'

const AdminPage = lazy(() => import('./pages/settings/AdminPage'))
const ExtensionPage = lazy(() => import('./pages/settings/ExtensionPage'))

function Splash() {
  const { t } = useI18n()
  return (
    <div className="flex h-screen w-full items-center justify-center bg-background">
      <div className="flex items-center gap-2 text-[13px] text-muted-foreground">
        <Loader2 className="h-4 w-4 animate-spin" />
        {t('app.loading')}
      </div>
    </div>
  )
}

function RequireAuth({ children }) {
  const { isLoading, isLoggedIn } = useAuth()
  const location = useLocation()
  if (isLoading) return <Splash />
  if (!isLoggedIn) {
    return (
      <Navigate
        to="/login"
        replace
        state={{ from: location.pathname + location.search }}
      />
    )
  }
  return children
}

function RequireAdmin({ children }) {
  const { t } = useI18n()
  const { user } = useAuth()
  if (user?.role !== 'admin') {
    return (
      <StatePage
        icon="shield"
        title={t('settings.noAccessTitle')}
        description={t('settings.noAccessDesc')}
      />
    )
  }
  return children
}

function LegacyChannelRedirect() {
  const { channelId, threadId } = useParams()
  const target = threadId
    ? `/chat/ch/${channelId}/t/${threadId}`
    : `/chat/ch/${channelId}`
  return <Navigate to={target} replace />
}

function NotFound() {
  const { t } = useI18n()
  const navigate = useNavigate()
  return (
    <StatePage
      icon="warning"
      title={t('app.notFoundTitle')}
      description={t('app.notFoundDesc')}
      action={
        <Button size="sm" variant="secondary" onClick={() => navigate('/chat')}>
          {t('nav.chat')}
        </Button>
      }
    />
  )
}

function PublicRoutes() {
  const location = useLocation()
  if (location.pathname === '/desktop') {
    return (
      <Routes>
        <Route path="/desktop" element={<DesktopLoginPage />} />
        <Route path="*" element={<Navigate to="/login" replace />} />
      </Routes>
    )
  }
  return (
    <Routes>
      <Route path="/login" element={<LoginPage />} />
      <Route path="*" element={<Navigate to="/login" replace />} />
    </Routes>
  )
}


function ModelRefreshLifecycle() {
  const { user, isLoggedIn } = useAuth()
  const isAdmin = Boolean(isLoggedIn && user?.role === 'admin')

  useEffect(() => {
    if (!isAdmin || typeof window === 'undefined') return undefined
    const trigger = () => {
      void requestStaleModelRefresh()
    }
    const onVisibility = () => {
      if (typeof document !== 'undefined' && document.visibilityState === 'visible') trigger()
    }
    trigger()
    window.addEventListener('focus', trigger)
    window.addEventListener('online', trigger)
    if (typeof document !== 'undefined') {
      document.addEventListener('visibilitychange', onVisibility)
    }
    return () => {
      window.removeEventListener('focus', trigger)
      window.removeEventListener('online', trigger)
      if (typeof document !== 'undefined') {
        document.removeEventListener('visibilitychange', onVisibility)
      }
    }
  }, [isAdmin])

  return null
}

function AuthedShell() {
  const { t } = useI18n()
  const location = useLocation()
  const { showSessionExpired } = useAuth()
  const { isLoading: entitlementsLoading, isBlocked, entitlements } = useEntitlements()
  const { accessFallback, banners, routes: extraRoutes = [] } = useExtensions()
  const isSettings = location.pathname === '/settings' || location.pathname.startsWith('/settings/')
  const backgroundRef = useRef(
    isSettings
      ? { pathname: '/chat', search: '', hash: '', state: null, key: 'settings-fallback' }
      : location,
  )

  if (entitlementsLoading) return <Splash />

  if (isBlocked()) {
    return (
      <div
        className="flex h-screen flex-col overflow-hidden bg-background"
        style={{ height: 'var(--app-viewport-height, 100dvh)' }}
      >
        <TopBar />
        {accessFallback || (
          <StatePage
            icon="shield"
            title={t('app.blockedTitle')}
            description={entitlements?.messages?.join(' · ') || t('app.blockedDesc')}
            action={
              <Button size="sm" onClick={() => window.location.reload()}>
                {t('app.reload')}
              </Button>
            }
          />
        )}
      </div>
    )
  }

  if (!isSettings) backgroundRef.current = location
  const backgroundLocation = isSettings ? backgroundRef.current : location

  return (
    <div
      className="flex h-screen flex-col overflow-hidden bg-background"
      style={{ height: 'var(--app-viewport-height, 100dvh)' }}
    >
      <ModelRefreshLifecycle />
      <TopBar />
      {banners}
      {showSessionExpired ? (
        <div className="flex items-center justify-center border-b border-warning/30 bg-warning/10 px-3 py-1.5 text-[12px] text-warning">
          {t('app.sessionExpired')}
        </div>
      ) : null}
      <main className="min-h-0 flex-1 overflow-hidden">
        <Suspense fallback={<Splash />}>
          {/*
            Reset the error boundary per top-level section, not per URL. Keying it
            by `pathname` remounted the whole route on every navigation, so
            switching conversations rebuilt the chat page (sidebar refetch,
            skeleton flash, scroll reset) even though only :threadId changed.
          */}
          <ErrorBoundary key={backgroundLocation.pathname.split('/')[1] || 'root'}>
            <Routes location={backgroundLocation}>
              <Route path="/" element={<Navigate to="/chat" replace />} />
              <Route path="/chat" element={<ChatPage />} />
              <Route path="/chat/ai/:threadId" element={<ChatPage />} />
              <Route path="/chat/ch/:channelId" element={<ChatPage />} />
              <Route path="/chat/ch/:channelId/t/:channelThreadId" element={<ChatPage />} />
              <Route path="/channels" element={<Navigate to="/chat" replace />} />
              <Route path="/channels/:channelId" element={<LegacyChannelRedirect />} />
              <Route path="/channels/:channelId/t/:threadId" element={<LegacyChannelRedirect />} />
              <Route path="/files" element={<FilesPage />} />
              <Route path="/files/*" element={<FilesPage />} />
              {extraRoutes.map((route) => {
                const Component = route.component
                return (
                  <Route
                    key={route.path}
                    path={route.path}
                    element={route.element || (Component ? <Component /> : null)}
                  />
                )
              })}
              <Route path="*" element={<NotFound />} />
            </Routes>
          </ErrorBoundary>
        </Suspense>
        {isSettings ? (
          <Suspense fallback={<Splash />}>
            <ErrorBoundary key="settings">
              <Routes>
                <Route path="/settings" element={<SettingsLayout />}>
                  <Route index element={<Navigate to="profile" replace />} />
                  <Route path="profile" element={<ProfilePage />} />
                  <Route path="preferences" element={<PreferencesPage />} />
                  <Route path="connectors" element={<ConnectorsPage />} />
                  <Route path="projects" element={<ProjectsPage />} />
                  <Route path="subagents" element={<SubagentsPage />} />
                  <Route path="debug" element={<DebugPage />} />
                  <Route path="admin" element={<Navigate to="users" replace />} />
                  <Route
                    path="admin/:section"
                    element={
                      <RequireAdmin>
                        <AdminPage />
                      </RequireAdmin>
                    }
                  />
                  <Route
                    path="admin/ext/:id"
                    element={
                      <RequireAdmin>
                        <ExtensionPage />
                      </RequireAdmin>
                    }
                  />
                </Route>
              </Routes>
            </ErrorBoundary>
          </Suspense>
        ) : null}
      </main>
    </div>
  )
}

function AppFrame() {
  const { t } = useI18n()
  const location = useLocation()
  const { isLoading: configLoading, error: configError } = useAppConfig()
  const { isLoading: authLoading } = useAuth()

  if (configLoading || authLoading) return <Splash />

  if (configError) {
    return (
      <div className="flex h-screen items-center justify-center bg-background p-6">
        <div className="w-full max-w-md rounded-xl border border-border bg-card p-7 text-center">
          <div className="mx-auto mb-3 grid h-10 w-10 place-items-center rounded-full bg-warning/10 text-warning">
            <AlertTriangle className="h-5 w-5" />
          </div>
          <h1 className="text-lg font-semibold tracking-[-0.01em]">{t('app.loadFailedTitle')}</h1>
          <p className="mt-2 text-[13px] leading-6 text-muted-foreground">{t('app.loadFailedDesc')}</p>
          <p className="mt-2 break-words font-mono text-[11px] text-destructive">{configError}</p>
          <Button className="mt-4" size="sm" onClick={() => window.location.reload()}>
            {t('app.reload')}
          </Button>
        </div>
      </div>
    )
  }

  if (location.pathname === '/login' || location.pathname === '/desktop') {
    return <PublicRoutes />
  }

  return (
    <RequireAuth>
      <InferenceHealthProvider>
        <AuthedShell />
      </InferenceHealthProvider>
    </RequireAuth>
  )
}

export default function App({ extensions = {} }) {
  return (
    <ThemeProvider>
      <I18nProvider>
        <ExtensionsProvider value={extensions}>
          <BrowserRouter>
            <AppConfigProvider>
              <AuthProvider>
                <EntitlementsProvider failOpen={extensions.entitlementsFailOpen ?? true}>
                  <ToastContainer />
                  <AppFrame />
                </EntitlementsProvider>
              </AuthProvider>
            </AppConfigProvider>
          </BrowserRouter>
        </ExtensionsProvider>
      </I18nProvider>
    </ThemeProvider>
  )
}
