import { createTheme } from "@mui/material/styles";
import { PRESSED_BAR } from "./stateCues";
import tokensJson from "./tokens.json";

/**
 * The MUI theme is a MIRROR of the token source (src/theme/tokens.json) —
 * never a second place where colors are decided (VU-002). Flat surfaces:
 * elevation tinting is disabled globally (VU-003). Motion policy
 * (SRS_visual_ui.md §8): no ripple anywhere; transitions on hot-path
 * components are opted out per component, not per style.
 */

export const color = tokensJson.color as Record<string, string>;
const token = (name: string): string => color[name]!;
const fontUi = tokensJson.font.ui;
// The series palette (tokens.series) is consumed via CSS vars until the chart
// engine lands in v0.2; re-export from here when a TS consumer appears.

// VU-001: the application exposes one dark palette and no theme switch.
// VU-004/VU-026: the ordered series palette and contrast-targeted tokens feed the theme.
// VU-020: the only motion in the app is the rail width/label transition
// (SecondaryRail, its own sx), the startup overlay's fade and pulse
// (index.html) and toast entry. Everything MUI would animate is off here, at
// the theme: `transitions.create` yields no CSS transition (buttons, icons,
// switches, inputs, menus, dialogs, collapses all build theirs through it),
// every duration is 0 so transition components (Grow, Fade, Collapse) settle
// at once, ripples are off, the input autofill-probe keyframes are dropped and
// the busy spinner is a still arc. scripts/e2e-ui-sweep.mjs proves it.
const NO_DURATION = {
  shortest: 0,
  shorter: 0,
  short: 0,
  standard: 0,
  complex: 0,
  enteringScreen: 0,
  leavingScreen: 0,
} as const;
export const muiTheme = createTheme({
  transitions: {
    duration: NO_DURATION,
    create: () => "none",
    getAutoHeightDuration: () => 0,
  },
  palette: {
    mode: "dark",
    background: {
      default: token("surface-canvas"),
      paper: token("surface-raised"),
    },
    primary: { main: token("accent-primary"), dark: token("accent-primary-dark") },
    secondary: { main: token("accent-secondary"), dark: token("accent-secondary-dark") },
    info: { main: token("info"), dark: token("info-dark") },
    success: { main: token("success"), dark: token("success-dark") },
    warning: { main: token("warning"), dark: token("warning-dark") },
    error: { main: token("error"), dark: token("error-dark") },
    divider: token("border"),
    text: {
      primary: token("text-primary"),
      secondary: token("text-secondary"),
    },
  },
  typography: {
    fontFamily: fontUi,
    fontSize: 14,
    body1: { fontSize: 14 },
    body2: { fontSize: 12 },
    caption: { fontSize: 12 },
  },
  shape: { borderRadius: 4 },
  components: {
    // VU-024: one keyboard focus ring for every interactive element — 2 px
    // accent-primary outline at 2 px offset, on :focus-visible only (a mouse
    // press shows none). `body` lifts it over the zero outline MUI puts on
    // ButtonBase and InputBase. Switches, checkboxes, radios and slider thumbs
    // focus a hidden input; MUI marks their visible root `Mui-focusVisible`.
    MuiCssBaseline: {
      styleOverrides: {
        "body :focus-visible, body .Mui-focusVisible": {
          outline: `2px solid ${token("accent-primary")}`,
          outlineOffset: "2px",
        },
      },
    },
    // VU-024: a tab strip is exactly as tall as its tabs and the WebView clips
    // a ring drawn outside it, so a tab draws its ring 2 px inside its box.
    MuiTab: {
      styleOverrides: {
        root: { "&.Mui-focusVisible, &:focus-visible": { outlineOffset: "-2px" } },
      },
    },
    // VU-024: a switch's root clips its thumb's box (for the ripple, which is
    // off): let the thumb's ring show whole.
    MuiSwitch: {
      styleOverrides: { root: { overflow: "visible" } },
    },
    // VU-023: a selected toggle (renderer, Hex/Dec, PTP history …) differs in
    // shape, not only in colour and a faint fill: a 2 px bar along its foot.
    MuiToggleButton: {
      styleOverrides: {
        root: { "&.Mui-selected": { boxShadow: PRESSED_BAR } },
      },
    },
    // VU-003: no depth-based background tinting anywhere.
    MuiPaper: {
      defaultProps: { elevation: 0 },
      styleOverrides: { root: { backgroundImage: "none" } },
    },
    // Motion policy (VU-020): no ripple, ever.
    MuiButtonBase: {
      defaultProps: { disableRipple: true, disableTouchRipple: true },
    },
    // VU-020: MUI detects browser autofill with 10 ms keyframes on every
    // input; a desktop app has no autofill, so the probe animation goes.
    MuiInputBase: {
      styleOverrides: {
        input: { "&, &:-webkit-autofill": { animationName: "none", animationDuration: "0s" } },
      },
    },
    // VU-020: the busy indicator is a still three-quarter arc, not a spinner.
    MuiCircularProgress: {
      styleOverrides: {
        root: { animation: "none" },
        circle: { animation: "none", strokeDasharray: "80px, 200px", strokeDashoffset: 0 },
      },
    },
    MuiPopover: { defaultProps: { transitionDuration: 0 } },
    MuiMenu: { defaultProps: { transitionDuration: 0 } },
    MuiDialog: { defaultProps: { transitionDuration: 0 } },
    MuiCollapse: { defaultProps: { timeout: 0 } },
    MuiTooltip: {
      defaultProps: { arrow: false, enterDelay: 500 },
    },
    MuiButton: {
      defaultProps: { disableElevation: true },
      styleOverrides: { root: { textTransform: "none" } },
    },
    MuiOutlinedInput: {
      styleOverrides: {
        root: {
          backgroundColor: color["fill-subtle"],
          "& .MuiOutlinedInput-notchedOutline": {
            borderColor: color["border-hairline"],
          },
          "&:hover .MuiOutlinedInput-notchedOutline": {
            borderColor: color["border-hairline-hover"],
          },
          // VU-023: an invalid field's outline is dashed and 2 px, not only red.
          "&.Mui-error .MuiOutlinedInput-notchedOutline": { borderStyle: "dashed", borderWidth: 2 },
        },
      },
    },
  },
});
