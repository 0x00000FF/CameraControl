'use client';
import { useT } from '@/lib/i18n';
import { Button } from '@/components/ui/controls';
export default function ErrorPage({ error, reset }: { error: Error; reset: () => void }) {
  const tx = useT();
  return <div className="empty"><p>{tx('render_error', { message: error.message })}</p><Button onClick={reset}>{tx('retry')}</Button></div>;
}
