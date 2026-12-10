/**
 * VU-023: second, non-chromatic cues for states the colour already shows.
 * A pressed icon toggle draws a 2 px bar along its foot in its own glyph
 * colour (the same bar the theme gives a selected ToggleButton), so on and off
 * differ in shape when colour is not seen.
 */
export const PRESSED_BAR = "inset 0 -2px 0 currentColor";

export function pressedBarSx(pressed: boolean): { boxShadow: string } {
  return { boxShadow: pressed ? PRESSED_BAR : "none" };
}
