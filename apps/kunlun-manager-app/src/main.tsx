import { StrictMode } from 'react'
import ReactDOM from 'react-dom/client'
import {
  QueryCache,
  QueryClient,
  QueryClientProvider,
} from '@tanstack/react-query'
import { RouterProvider, createRouter } from '@tanstack/react-router'
import { I18nProvider } from '@/i18n/provider'
import { storedLang } from '@/i18n/translate'
import { handlePush, setQueryClient, useSession } from '@/stores/session'
import { inShell, ipc } from '@/lib/ipc'
import { isSignedOut, readRetryDelay, shouldRetryRead } from '@/lib/query'
import { setDisplayTz } from '@/lib/time'
import type { AppConfig } from '@/lib/types'
import { FontProvider } from './context/font-provider'
import { ThemeProvider } from './context/theme-provider'
// Generated routes
import { routeTree } from './routeTree.gen'
// Styles
import './styles/index.css'

const queryClient = new QueryClient({
  defaultOptions: {
    queries: {
      retry: shouldRetryRead,
      retryDelay: readRetryDelay,
      refetchOnWindowFocus: false,
      staleTime: 10 * 1000,
    },
    mutations: {
      retry: false,
    },
  },
  queryCache: new QueryCache({
    onError: (error) => {
      if (isSignedOut(error) && useSession.getState().login) {
        useSession.getState().clear()
        void router.navigate({ to: '/sign-in' })
      }
    },
  }),
})
setQueryClient(queryClient)

const router = createRouter({
  routeTree,
  context: { queryClient },
  defaultPreload: 'intent',
  defaultPreloadStaleTime: 0,
})

declare module '@tanstack/react-router' {
  interface Register {
    router: typeof router
  }
}

window.addEventListener('error', (e) => {
  void ipc.log('error', `${e.message} at ${e.filename}:${e.lineno}`)
})
window.addEventListener('unhandledrejection', (e) => {
  const r: unknown = e.reason
  void ipc.log(
    'warn',
    `unhandled rejection: ${r instanceof Error ? r.message : JSON.stringify(r)}`
  )
})

/**
 * Reads the settings from the shell and re-attaches to a running session (after a reload of the
 * window), then renders.
 */
async function bootstrap() {
  let config: AppConfig | null = null
  if (inShell()) {
    try {
      config = await ipc.appInfo()
    } catch {
      config = null
    }
    useSession.getState().setConfig(config)
    setDisplayTz(config?.tz ?? 'Asia/Shanghai')
    try {
      const view = await ipc.attach(handlePush)
      if (view) useSession.getState().setLogin(view)
    } catch {
      // No session to attach to: the sign-in page follows.
    }
  } else {
    setDisplayTz(Intl.DateTimeFormat().resolvedOptions().timeZone)
  }
  const lang = storedLang() ?? config?.lang ?? 'en'

  const rootElement = document.getElementById('root')!
  if (!rootElement.innerHTML) {
    ReactDOM.createRoot(rootElement).render(
      <StrictMode>
        <QueryClientProvider client={queryClient}>
          <I18nProvider initial={lang}>
            <ThemeProvider>
              <FontProvider>
                <RouterProvider router={router} />
              </FontProvider>
            </ThemeProvider>
          </I18nProvider>
        </QueryClientProvider>
      </StrictMode>
    )
  }
}

void bootstrap()
