import { Suspense, lazy } from 'react'
import { BrowserRouter, Navigate, Route, Routes, useLocation, useNavigate, useParams } from 'react-router-dom'
import { AlertTriangle, Loader2, LogIn } from 'lucide-react'
import { TopBar } from './shell/TopBar'
import LoginPage from './pages/LoginPage'
import ChatPage from './pages/ChatPage'
import FilesPage from './pages/FilesPage'
import SettingsLayout from './pages/settings/SettingsLayout'
import ProfilePage from './pages/settings/ProfilePage'
import PreferencesPage from './pages/settings/PreferencesPage'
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

function RequireAccess({ children }) {
  const { t } = useI18n()
  const navigate = useNavigate()
  const location = useLocation()
  const { isBlocked, entitlements } = useEntitlements()
  const { identityId, isLoggedIn } = useAuth()
  const { accessFallback } = useExtensions()

  if (isBlocked()) {
    if (accessFallback) return accessFallback
    return (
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
    )
  }

  if (!identityId && !isLoggedIn) {
    return (
      <StatePage
        icon="lock"
        title={t('app.loginRequiredTitle')}
        description={t('app.loginRequiredDesc')}
        action={
          <Button
            size="sm"
            onClick={() =>
              navigate('/login', { state: { from: location.pathname + location.search } })
            }
          >
            <LogIn className="h-4 w-4" />
            {t('auth.signIn')}
          </Button>
        }
      />
    )
  }

  return children
}

function RequireLogin({ children }) {
  const { t } = useI18n()
  const navigate = useNavigate()
  const location = useLocation()
  const { isLoggedIn } = useAuth()
  if (!isLoggedIn) {
    return (
      <StatePage
        icon="lock"
        title={t('settings.anonymousTitle')}
        description={t('settings.anonymousDesc')}
        action={
          <Button
            size="sm"
            onClick={() =>
              navigate('/login', { state: { from: location.pathname + location.search } })
            }
          >
            <LogIn className="h-4 w-4" />
            {t('auth.signIn')}
          </Button>
        }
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

function AppFrame() {
  const { t } = useI18n()
  const location = useLocation()
  const { isLoading: configLoading, error: configError } = useAppConfig()
  const { showSessionExpired } = useAuth()
  const { isLoading: entitlementsLoading } = useEntitlements()
  const { banners, routes: extraRoutes = [] } = useExtensions()

  if (configLoading || entitlementsLoading) return <Splash />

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

  if (location.pathname === '/login') {
    return (
      <Routes>
        <Route path="/login" element={<LoginPage />} />
        <Route path="*" element={<Navigate to="/login" replace />} />
      </Routes>
    )
  }

  return (
    <div className="flex h-screen flex-col overflow-hidden bg-background">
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
        <ErrorBoundary key={location.pathname.split('/')[1] || 'root'}>
        <Routes>
          <Route path="/" element={<Navigate to="/chat" replace />} />
          <Route
            path="/chat"
            element={
              <RequireAccess>
                <ChatPage />
              </RequireAccess>
            }
          />
          <Route
            path="/chat/ai/:threadId"
            element={
              <RequireAccess>
                <ChatPage />
              </RequireAccess>
            }
          />
          <Route
            path="/chat/ch/:channelId"
            element={
              <RequireAccess>
                <ChatPage />
              </RequireAccess>
            }
          />
          <Route
            path="/chat/ch/:channelId/t/:channelThreadId"
            element={
              <RequireAccess>
                <ChatPage />
              </RequireAccess>
            }
          />
          <Route path="/channels" element={<Navigate to="/chat" replace />} />
          <Route path="/channels/:channelId" element={<LegacyChannelRedirect />} />
          <Route path="/channels/:channelId/t/:threadId" element={<LegacyChannelRedirect />} />
          <Route
            path="/files"
            element={
              <RequireAccess>
                <FilesPage />
              </RequireAccess>
            }
          />
          <Route
            path="/files/*"
            element={
              <RequireAccess>
                <FilesPage />
              </RequireAccess>
            }
          />
          <Route
            path="/settings"
            element={
              <RequireLogin>
                <SettingsLayout />
              </RequireLogin>
            }
          >
            <Route index element={<Navigate to="profile" replace />} />
            <Route path="profile" element={<ProfilePage />} />
            <Route path="preferences" element={<PreferencesPage />} />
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
      </main>
    </div>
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
                  <InferenceHealthProvider>
                    <ToastContainer />
                    <AppFrame />
                  </InferenceHealthProvider>
                </EntitlementsProvider>
              </AuthProvider>
            </AppConfigProvider>
          </BrowserRouter>
        </ExtensionsProvider>
      </I18nProvider>
    </ThemeProvider>
  )
}
