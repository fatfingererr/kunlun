/**
 * Fonts of the window. Each name becomes a class on the root element (`font-system`,
 * `font-inter`); the families are defined in `styles/theme.css` with system fonts only, so the
 * window loads nothing from the network: `system` is the platform's UI font with its Chinese
 * companion (Segoe UI and Microsoft YaHei on Windows), `inter` uses Inter when it is installed
 * and the same fallbacks otherwise.
 */
export const fonts = ['system', 'inter'] as const
