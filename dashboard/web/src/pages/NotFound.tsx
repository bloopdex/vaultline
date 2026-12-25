import { Link } from "react-router";
import { SearchX } from "lucide-react";
import { Card } from "../components/ui/card";
import { EmptyState } from "../components/ui/feedback";
import { Button } from "../components/ui/button";

export function NotFoundPage({ what = "This page" }: { what?: string }) {
  return (
    <Card>
      <EmptyState
        icon={SearchX}
        title={`${what} does not exist`}
        action={
          <Button asChild variant="secondary">
            <Link to="/">Back to the overview</Link>
          </Button>
        }
      />
    </Card>
  );
}
