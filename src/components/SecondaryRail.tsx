import { Box, ButtonBase, Divider, IconButton, Tooltip, Typography } from "@mui/material";
import type { SvgIconComponent } from "@mui/icons-material";
import ChevronLeftIcon from "@mui/icons-material/ChevronLeft";
import ChevronRightIcon from "@mui/icons-material/ChevronRight";

// Secondary rail geometry mirrors the primary rail (SRS_visual_ui.md §4.4,
// §5.4 Simulation, §5.6 Protocols).
const RAIL_COLLAPSED = 65;
const RAIL_EXPANDED = 240;
const RAIL_TRANSITION = "width 225ms cubic-bezier(0.4, 0, 0.6, 1)";
const LABEL_TRANSITION = "opacity 225ms cubic-bezier(0.4, 0, 0.6, 1)";
const NO_MOTION = { "@media (prefers-reduced-motion: reduce)": { transition: "none" } } as const;

export interface RailPage<Id extends string> {
  readonly id: Id;
  readonly label: string;
  readonly icon: SvgIconComponent;
  /**
   * A page not built yet is listed disabled with this caption (§5.6), never
   * hidden: the caption shows under the label when expanded and in the
   * tooltip when collapsed.
   */
  readonly unavailable?: string;
}

/**
 * The collapsible secondary rail shared by Simulation and Protocols: 65/240
 * px, a 48 px title row with the collapse toggle, 48 px entries. Test ids are
 * `<testIdPrefix>-rail`, `-rail-toggle` and `-nav-<page>`.
 */
export function SecondaryRail<Id extends string>(props: {
  readonly title: string;
  readonly testIdPrefix: string;
  readonly pages: readonly RailPage<Id>[];
  readonly activePage: Id;
  readonly onSelect: (id: Id) => void;
  readonly expanded: boolean;
  readonly onToggle: () => void;
}) {
  const { title, testIdPrefix, pages, activePage, onSelect, expanded, onToggle } = props;
  const toggleLabel = expanded
    ? `Collapse ${title.toLowerCase()} rail`
    : `Expand ${title.toLowerCase()} rail`;

  return (
    <Box
      component="nav"
      aria-label={title}
      data-testid={`${testIdPrefix}-rail`}
      data-expanded={expanded ? "true" : "false"}
      sx={{
        width: expanded ? RAIL_EXPANDED : RAIL_COLLAPSED,
        transition: RAIL_TRANSITION,
        ...NO_MOTION,
        flexShrink: 0,
        bgcolor: "background.paper",
        borderRight: "1px solid var(--border)",
        overflowX: "hidden",
        display: "flex",
        flexDirection: "column",
      }}
    >
      <Box
        sx={{
          height: 48,
          flexShrink: 0,
          display: "flex",
          alignItems: "center",
          pl: expanded ? "20px" : 0,
          pr: expanded ? "8px" : 0,
          justifyContent: expanded ? "space-between" : "center",
        }}
      >
        <Typography
          noWrap
          sx={{
            fontSize: 20,
            fontWeight: 500,
            color: "text.secondary",
            opacity: expanded ? 1 : 0,
            width: expanded ? "auto" : 0,
            overflow: "hidden",
            transition: LABEL_TRANSITION,
            ...NO_MOTION,
          }}
        >
          {title}
        </Typography>
        <Tooltip title={toggleLabel} placement="right">
          <IconButton
            size="small"
            onClick={onToggle}
            aria-label={toggleLabel}
            aria-pressed={expanded}
            data-testid={`${testIdPrefix}-rail-toggle`}
          >
            {expanded ? <ChevronLeftIcon fontSize="small" /> : <ChevronRightIcon fontSize="small" />}
          </IconButton>
        </Tooltip>
      </Box>
      <Divider />
      {pages.map((page) => {
        const selected = page.id === activePage;
        const disabled = page.unavailable !== undefined;
        const Icon = page.icon;
        const tooltip = expanded
          ? ""
          : disabled
            ? `${page.label} — ${page.unavailable}`
            : page.label;
        return (
          <Tooltip key={page.id} title={tooltip} placement="right">
            {/* span: a disabled button fires no events, so the tooltip needs a host */}
            <Box component="span" sx={{ display: "block", flexShrink: 0 }}>
              <ButtonBase
                onClick={() => onSelect(page.id)}
                disabled={disabled}
                aria-label={page.label}
                aria-current={selected ? "page" : undefined}
                aria-description={page.unavailable}
                data-testid={`${testIdPrefix}-nav-${page.id}`}
                sx={{
                  height: 48,
                  px: "20px",
                  justifyContent: "flex-start",
                  width: "100%",
                  bgcolor: selected ? "var(--fill-subtle)" : "transparent",
                  color: selected ? "var(--accent-primary)" : "var(--text-secondary)",
                  "&:hover": { bgcolor: "var(--fill-subtle)" },
                  "&.Mui-disabled": { opacity: 0.38 },
                }}
              >
                <Box sx={{ display: "inline-flex", width: 24, flexShrink: 0 }}>
                  <Icon fontSize="small" />
                </Box>
                <Box
                  sx={{
                    ml: "24px",
                    minWidth: 0,
                    textAlign: "left",
                    opacity: expanded ? 1 : 0,
                    transition: LABEL_TRANSITION,
                    ...NO_MOTION,
                  }}
                >
                  <Typography noWrap sx={{ fontSize: 16, color: "inherit", lineHeight: disabled ? 1.25 : undefined }}>
                    {page.label}
                  </Typography>
                  {disabled ? (
                    <Typography
                      noWrap
                      sx={{ fontSize: 12, color: "inherit", lineHeight: 1.3 }}
                      data-testid={`${testIdPrefix}-nav-${page.id}-caption`}
                    >
                      {page.unavailable}
                    </Typography>
                  ) : null}
                </Box>
              </ButtonBase>
            </Box>
          </Tooltip>
        );
      })}
    </Box>
  );
}
