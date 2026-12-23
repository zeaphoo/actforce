import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'
import en from '../../locales/en.js'
import zh from '../../locales/zh.js'

const COMPONENT_FILES = [
  'src/components/ModelManagement.jsx',
  'src/components/models/ModelsOverview.jsx',
  'src/components/models/AddModelService.jsx',
  'src/components/models/ModelRegionSelect.jsx',
  'src/components/models/ModelAuthPanels.jsx',
  'src/components/models/ModelLocalProviders.jsx',
  'src/components/models/ModelCustomEndpoint.jsx',
  'src/components/models/ProviderUsageSummary.jsx',
  'src/components/models/ModelAdvancedEditor.jsx',
  'src/components/models/ModelProviderDetailScreen.jsx',
  'src/components/models/ProviderDetail.jsx',
]

function read(path) {
  return readFileSync(new URL(`../../../${path}`, import.meta.url), 'utf8')
}

function lookup(dict, key) {
  return key.split('.').reduce((acc, part) => (acc && typeof acc === 'object' ? acc[part] : undefined), dict)
}

test('new Models UI components only reference locale keys present in en and zh', () => {
  const pattern = /['"]((?:models|providerUsage|common)\.[A-Za-z0-9_.-]+)['"]/g
  const keys = new Set()
  for (const file of COMPONENT_FILES) {
    const source = read(file)
    let match
    while ((match = pattern.exec(source)) !== null) keys.add(match[1])
  }
  assert.ok(keys.size > 100)
  for (const key of keys) {
    assert.equal(typeof lookup(en, key), 'string', `en missing ${key}`)
    assert.equal(typeof lookup(zh, key), 'string', `zh missing ${key}`)
    assert.notEqual(lookup(en, key).trim(), '', `en blank ${key}`)
    assert.notEqual(lookup(zh, key).trim(), '', `zh blank ${key}`)
  }
})

test('Models screen orchestration and UI contracts are wired to pure modules', () => {
  const management = read('src/components/ModelManagement.jsx')
  assert.match(management, /useNavigate/)
  assert.match(management, /onModelsRefreshed/)
  assert.match(management, /buildModelOverview/)
  assert.match(management, /ModelAdvancedEditor/)
  assert.match(management, /ModelProviderDetailScreen/)
  assert.match(management, /AddModelService/)
  assert.doesNotMatch(management, /AddProviderModal/)
  assert.doesNotMatch(management, /requestStaleModelRefresh/)
  assert.doesNotMatch(management, /models\/refresh/)

  const overview = read('src/components/models/ModelsOverview.jsx')
  assert.match(overview, /ProviderIcon/)
  assert.doesNotMatch(overview, /enableAll/)
  assert.match(overview, /models\.overview\.default/)

  const add = read('src/components/models/AddModelService.jsx')
  assert.match(add, /buildProviderCatalogView/)
  assert.match(add, /runModelSetup/)
  assert.match(add, /runOAuthModelSetup/)
  assert.match(add, /retryModelSetupDiscovery/)
  assert.match(add, /showAllServices/)

  const auth = read('src/components/models/ModelAuthPanels.jsx')
  assert.match(auth, /startOAuthFlowClient/)
  assert.doesNotMatch(auth, /localStorage/)
  assert.match(auth, /onUnmount|aliveRef/)

  const local = read('src/components/models/ModelLocalProviders.jsx')
  assert.match(local, /probeLocalProviders/)
  assert.match(local, /buildLocalConnectRequest/)
  assert.match(local, /buildManualLocalConnectRequest/)
  assert.match(local, /localStartHintPresets/)

  const custom = read('src/components/models/ModelCustomEndpoint.jsx')
  assert.match(custom, /validateCustomEndpoint/)
  assert.match(custom, /buildCustomConnectRequest/)
  assert.match(custom, /mapConnectErrorToFieldErrors/)

  const usage = read('src/components/models/ProviderUsageSummary.jsx')
  assert.match(usage, /readProviderUsageCache/)
  assert.match(usage, /role="progressbar"/)
  assert.match(usage, /role="alert"/)
})

test('lifecycle refresh, admin landing, picker empty state and Kimi sprite contracts', () => {
  const app = read('src/App.jsx')
  assert.match(app, /requestStaleModelRefresh/)
  assert.match(app, /addEventListener\('focus'/)
  assert.match(app, /addEventListener\('online'/)
  assert.match(app, /visibilitychange/)

  const admin = read('src/pages/settings/AdminPage.jsx')
  assert.match(admin, /modelsView/)
  assert.match(admin, /initialView/)
  assert.match(admin, /initialAddSegment/)
  assert.match(admin, /max-w-6xl/)
  assert.match(admin, /replace: true, state: null/)

  const thread = read('src/components/Thread.jsx')
  assert.match(thread, /onModelsRefreshed/)
  assert.match(thread, /requestStaleModelRefresh/)
  assert.match(thread, /modelsView: 'add'/)
  assert.match(thread, /chat\.model\.configureModels/)
  assert.match(thread, /chat\.model\.contactAdmin/)

  const sprite = read('public/provider-icons.svg')
  assert.match(sprite, /id="kimi"[^>]*><rect[^>]*fill="#0b0b0b"/)
})
