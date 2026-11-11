import Hls from "hls.js";

/** 起播阶段持续加载失败多久后提示用户（毫秒）。 */
export const STARTUP_FAILURE_MS = 10000;

/**
 * 起播失败监视：首个分片缓冲成功之前，如果分片或密钥请求在激活页面上已持续失败超过
 * {@link STARTUP_FAILURE_MS}，就把错误交给界面显示，而不是等 hls.js 多轮重试耗尽后才报错。
 *
 * 只负责提示，不改变原有的后台重试与静默恢复；媒体恢复后界面会在开始播放时自行清除错误。
 *
 * @param hls 当前播放源对应的 hls.js 实例
 * @param isActive 页面是否处于激活状态；失活期间的错误不提示
 * @param report 提示回调，参数为 `错误类型/错误详情`
 * @returns 重新计时函数，在用户手动重试或页面重新激活时调用
 */
export function watchStartupFailure(hls: Hls, isActive: () => boolean, report: (message: string) => void): () => void {
  let since: number | null = null;
  let started = false;
  const begin = () => { since ??= performance.now(); };
  hls.on(Hls.Events.KEY_LOADING, begin);
  hls.on(Hls.Events.FRAG_LOADING, begin);
  hls.on(Hls.Events.FRAG_BUFFERED, () => { started = true; });
  hls.on(Hls.Events.ERROR, (_event, data) => {
    if (started || since === null || !isActive()) return;
    if (data.type !== Hls.ErrorTypes.NETWORK_ERROR || performance.now() - since < STARTUP_FAILURE_MS) return;
    report(`${data.type}/${data.details}`);
  });
  return () => { if (since !== null) since = performance.now(); };
}
