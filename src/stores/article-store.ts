import { create } from 'zustand';
import {
  loadArticles, refreshArticles, checkNewArticles, appendArticles,
  type Article, type AppendRow, type UpdateCandidate,
} from '@/api/articles';
import { formatError } from '@/utils/error';

interface ArticleStore {
  articles: Article[];
  updatedAt: string;
  /** 更新提醒在本次应用运行期间仅显示一次。 */
  hasShownUpdateReminder: boolean;
  loading: boolean;
  checking: boolean;
  candidates: UpdateCandidate[];
  pendingAppend: AppendRow[] | null;
  loadError: string | null;
  /** 同步统计表并刷新萌百资料。 */
  refresh: () => ReturnType<typeof refreshArticles>;
  /** 检查新增条目并载入待审核候选。 */
  check: () => ReturnType<typeof checkNewArticles>;
  /** 提交用户确认的行。 */
  append: (rows: AppendRow[]) => ReturnType<typeof appendArticles>;
  finishAppendVerification: (existingTitles: string[]) => void;
}

let loadingAtStartup: Promise<void> | undefined;

/** 等待初始缓存读取完成，避免它覆盖后续同步结果。 */
const loadOnce = (set: (partial: Partial<ArticleStore>) => void) => {
  loadingAtStartup ??= loadArticles()
    .then((snapshot) => set(snapshot))
    .catch((error: unknown) => set({ loadError: formatError(error) }));
  return loadingAtStartup;
};

export const useArticleStore = create<ArticleStore>((set) => ({
  articles: [],
  updatedAt: '',
  hasShownUpdateReminder: false,
  loading: false,
  checking: false,
  candidates: [],
  pendingAppend: null,
  loadError: null,

  refresh: async () => {
    set({ loading: true });
    try {
      await loadOnce(set);
      const result = await refreshArticles();
      set({ ...result.snapshot, loadError: null });
      return result;
    } finally {
      set({ loading: false });
    }
  },

  check: async () => {
    set({ checking: true, candidates: [] });
    try {
      await loadOnce(set);
      const result = await checkNewArticles();
      set({ ...result.snapshot, candidates: result.candidates, loadError: null });
      return result;
    } finally {
      set({ checking: false });
    }
  },

  append: async (rows) => {
    await loadOnce(set);
    const result = await appendArticles(rows);
    if (result.status === 'unknown') {
      set({ pendingAppend: rows });
    } else if (result.status === 'written') {
      const written = new Set(result.written);
      set((state) => ({
        ...result.snapshot,
        loadError: result.snapshot ? null : state.loadError,
        candidates: state.candidates.filter((candidate) => !written.has(candidate.title)),
      }));
    }
    return result;
  },

  finishAppendVerification: (existingTitles) => {
    const existing = new Set(existingTitles);
    set((state) => ({
      pendingAppend: null,
      candidates: state.candidates.filter((candidate) => !existing.has(candidate.title)),
    }));
  },
}));

/** 应用和统计页共用一次缓存读取。 */
export const initArticles = () => loadOnce(useArticleStore.setState);
