// 服务端到期时间保存为补零的 Unix 秒；页面转换为用户本地时间，并显示时区。
// 无效或超出 Date 范围的值不能冒充仍然有效的授权时间。
export function formatGrantExpiry(unixSeconds: string): string {
  if (!/^[0-9]+$/.test(unixSeconds)) return '时间未知，请重新查询授权';
  const seconds = Number(unixSeconds);
  const date = new Date(seconds * 1000);
  if (!Number.isSafeInteger(seconds) || !Number.isFinite(date.getTime())) {
    return '时间未知，请重新查询授权';
  }
  return date.toLocaleString('zh-CN', { hour12: false, timeZoneName: 'short' });
}
