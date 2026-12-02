import { createFileRoute } from '@tanstack/react-router'
import { TaskDetail } from '@/features/tasks/task-detail'

export const Route = createFileRoute('/_authenticated/tasks/$taskId')({
  component: RouteComponent,
})

// eslint-disable-next-line react-refresh/only-export-components
function RouteComponent() {
  const { taskId } = Route.useParams()
  return <TaskDetail key={taskId} taskId={Number(taskId)} />
}
