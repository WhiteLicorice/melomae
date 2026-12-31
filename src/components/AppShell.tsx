import type { ReactNode } from "react";

export type PrimaryRouteId = "restore" | "queue" | "history" | "settings";
export type RouteId = PrimaryRouteId | "nvidia-setup" | "about" | "compare";

const NAV_ITEMS: ReadonlyArray<{ id: PrimaryRouteId; label: string }> = [
  { id: "restore", label: "Restore" },
  { id: "queue", label: "Queue" },
  { id: "history", label: "History" },
  { id: "settings", label: "Settings" },
];

function navForRoute(
  route: RouteId,
  activeOrigin?: "queue" | "history",
): PrimaryRouteId {
  if (route === "nvidia-setup" || route === "about") {
    return "settings";
  }
  if (route === "compare") {
    return activeOrigin ?? "queue";
  }
  return route;
}

interface AppShellProps {
  route: RouteId;
  activeOrigin?: "queue" | "history";
  onNavigate: (route: RouteId) => void;
  children: ReactNode;
}

export function AppShell({
  route,
  activeOrigin,
  onNavigate,
  children,
}: AppShellProps) {
  const activeNav = navForRoute(route, activeOrigin);
  return (
    <div className="app-frame">
      <a
        className="skip-link"
        href="#main-content"
        onClick={(event) => {
          event.preventDefault();
          const main = document.getElementById("main-content");
          if (main) {
            main.focus();
          }
        }}
      >
        Skip to content
      </a>
      <aside className="app-rail">
        <div className="rail-brand">
          <span className="rail-title">Melomae</span>
        </div>
        <nav aria-label="Primary" className="rail-nav">
          <ul className="rail-list">
            {NAV_ITEMS.map((item) => {
              const active = item.id === activeNav;
              return (
                <li key={item.id}>
                  <button
                    type="button"
                    className={active ? "rail-item rail-item-active" : "rail-item"}
                    aria-current={active ? "page" : undefined}
                    onClick={() => onNavigate(item.id)}
                  >
                    {item.label}
                  </button>
                </li>
              );
            })}
          </ul>
        </nav>
      </aside>
      <main id="main-content" className="app-main" tabIndex={-1}>
        <div className="work-area">{children}</div>
      </main>
    </div>
  );
}
