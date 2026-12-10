import { createTheme } from "@mui/material/styles";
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
// VU-020: global ripple is disabled; motion is limited at component sites.
export const muiTheme = createTheme({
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
    // VU-003: no depth-based background tinting anywhere.
    MuiPaper: {
      defaultProps: { elevation: 0 },
      styleOverrides: { root: { backgroundImage: "none" } },
    },
    // Motion policy: no ripple, ever.
    MuiButtonBase: {
      defaultProps: { disableRipple: true, disableTouchRipple: true },
    },
    MuiButton: {
      defaultProps: { disableElevation: true },
      styleOverrides: { root: { textTransform: "none" } },
    },
    MuiTooltip: {
      defaultProps: { arrow: false, enterDelay: 500 },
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
        },
      },
    },
  },
});
