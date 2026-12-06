import { Channel, invoke } from '@tauri-apps/api/core';

/** 表格数据可晚于最终文本到达；预览文本只在生成期间使用。 */
export interface PreviewHandlers<T> {
  onData: (data: T) => void;
  onPreview: (wikitext: string, first: boolean) => void;
}

/** 调用生成命令，并在命令结束后忽略迟到的文本预览。 */
export async function invokeWithPreview<P extends { wikitext: string; data?: unknown }, R>(
  command: string,
  args: Record<string, unknown>,
  handlers: PreviewHandlers<NonNullable<P['data']>>,
): Promise<R> {
  let finished = false;
  const channel = new Channel<P>();
  channel.onmessage = ({ wikitext, data }) => {
    const hasData = data !== undefined && data !== null;
    if (hasData) { handlers.onData(data); }
    if (!finished) { handlers.onPreview(wikitext, hasData); }
  };
  try {
    return await invoke<R>(command, { ...args, channel });
  } finally {
    finished = true;
  }
}
