import { useEffect, useState } from "react";
import { getDesktopSession, getShortcutReach, type DesktopSessionKind, type ShortcutReach } from "./bridge";
import { isLinux } from "./platform";

/** Linux only: which session Clipy runs in, read once. */
export function useDesktopSession(): DesktopSessionKind | null {
  const [session, setSession] = useState<DesktopSessionKind | null>(null);
  useEffect(() => {
    if (!isLinux) return;
    let active = true;
    void getDesktopSession().then((kind) => active && setSession(kind));
    return () => {
      active = false;
    };
  }, []);
  return session;
}

/** Which shortcuts work from other apps; `null` until a Linux desktop says. */
export function useShortcutReach(): ShortcutReach | null {
  const [reach, setReach] = useState<ShortcutReach | null>(isLinux ? null : "all");
  useEffect(() => {
    if (!isLinux) return;
    let active = true;
    void getShortcutReach().then((value) => active && setReach(value));
    return () => {
      active = false;
    };
  }, []);
  return reach;
}
