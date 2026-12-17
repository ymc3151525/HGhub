import { useCallback, useEffect, useRef, useState } from "react";
import Feed from "../components/Feed";
import { api } from "../api";
import type { VideoCard } from "../types";
import { useStore } from "../store";

export default function Home({ active, bottomInset }: { active: boolean; bottomInset: number }) {
  const { toast, lineReady } = useStore();
  const [items, setItems] = useState<VideoCard[]>([]);
  const [page, setPage] = useState(1);
  const [loading, setLoading] = useState(false);
  const [done, setDone] = useState(false);
  const [error, setError] = useState("");
  const [recovering, setRecovering] = useState(false);
  const loadingRef = useRef(false);
  const autoRecovered = useRef(false);

  const pull = useCallback(async (p: number, reset: boolean) => {
    const res = await api.feed(p, 10);
    const list = res?.items || [];
    setItems((prev) => {
      const seen = new Set(reset ? [] : prev.map((x) => x.id));
      const base = reset ? [] : prev;
      return [...base, ...list.filter((x) => !seen.has(x.id))];
    });
    setPage(p);
    setError("");
    if (!list.length || (res?.pagination && p >= res.pagination.pages)) setDone(true);
  }, []);

  const switchLine = useCallback(async () => {
    const r = await api.sourceSearch();
    const hit = r.items.find((i) => i.key === "latest" && i.ok)
      || r.items.find((i) => i.key === "permanent" && i.ok)
      || r.items.find((i) => i.ok);
    if (!hit) return "none" as const;
    if (hit.url === r.current) return "same" as const;
    await api.sourceApply(hit.url);
    toast(`已切换线路 · ${hit.name || hit.key}`, "ok");
    return "switched" as const;
  }, [toast]);

  const load = useCallback(async (p: number, reset = false) => {
    if (loadingRef.current) return;
    if (!reset && done) return;
    loadingRef.current = true;
    setLoading(true);
    if (reset) {
      setDone(false);
      setError("");
    }
    try {
      await pull(p, reset);
    } catch (e) {
      const msg = (e as Error).message || "加载失败";
      if (!autoRecovered.current) {
        autoRecovered.current = true;
        setRecovering(true);
        try {
          const outcome = await switchLine();
          if (outcome === "switched") {
            await pull(p, true);
            return;
          }
          setError(outcome === "none" ? "没有核验通过的官方线路" : msg);
          if (outcome !== "none") toast(msg, "info");
        } catch (err) {
          setError((err as Error).message || msg);
        } finally {
          setRecovering(false);
        }
      } else {
        setError(msg);
        toast(msg, "info");
      }
    } finally {
      loadingRef.current = false;
      setLoading(false);
    }
  }, [done, pull, switchLine, toast]);

  useEffect(() => { if (lineReady && !items.length) load(1); /* eslint-disable-next-line */ }, [lineReady]);

  const recover = async () => {
    setRecovering(true);
    autoRecovered.current = true;
    try {
      const outcome = await switchLine();
      if (outcome === "none") {
        setError("没有核验通过的官方线路");
        return;
      }
      await load(1, true);
    } catch (e) {
      setError((e as Error).message || "换线失败");
    } finally {
      setRecovering(false);
    }
  };

  const ids = items.map((v) => v.id);

  return (
    <div className="absolute inset-0 bg-black">
      {items.length ? (
        <Feed videoIds={ids} mode="home" active={active} bottomInset={bottomInset}
          onNearEnd={() => { if (!loading && !done) load(page + 1); }} />
      ) : error && !loading ? (
        <div className="absolute inset-0 flex flex-col items-center justify-center gap-3 px-8 text-center">
          <div className="text-[14px] text-white/90">信息流加载失败</div>
          <div className="text-[11.5px] text-white/50 leading-relaxed">{error}</div>
          <div className="flex gap-2 mt-1">
            <button onClick={() => load(1, true)} className="h-9 px-4 rounded-full bg-white/15 text-[12.5px] text-white pressable">重试</button>
            <button disabled={recovering} onClick={recover}
              className="h-9 px-4 rounded-full bg-white text-[12.5px] text-black font-semibold pressable disabled:opacity-60">
              {recovering ? "检索中…" : "检索线路"}
            </button>
          </div>
        </div>
      ) : (
        <div className="absolute inset-0 flex flex-col items-center justify-center gap-3">
          <div className="w-9 h-9 spinner" />
          {recovering && <div className="text-[12px] text-white/60">正在切换线路…</div>}
        </div>
      )}
    </div>
  );
}
