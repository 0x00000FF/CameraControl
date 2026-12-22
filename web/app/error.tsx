'use client';
import { Button } from '@/components/ui/controls';
export default function ErrorPage({ error, reset }: { error: Error; reset: () => void }) {
  return <div className="empty"><p>화면을 그리다 오류가 났습니다: {error.message}</p><Button onClick={reset}>다시 시도</Button></div>;
}
