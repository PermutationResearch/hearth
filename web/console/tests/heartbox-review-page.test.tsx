import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { HeartboxReviewView, type HeartboxReview } from "../src/pages/HeartboxReviewPage";

const review: HeartboxReview = {
  id: "11111111-2222-4333-8444-555555555555",
  session_id: "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee",
  generation: 3,
  base: "0123456789abcdef0123456789abcdef01234567",
  head: "fedcba9876543210fedcba9876543210fedcba98",
  manifest_sha256: "m".repeat(64),
  bundle_sha256: "b".repeat(64),
  sha256: "s".repeat(64),
  total_bytes: 512,
  files: [
    { path: "selected.txt", status: "modified", kind: "text", before: { sha256: "x", bytes: 7 }, after: { sha256: "y", bytes: 6 }, diff: "-before\n+after\n" },
    { path: "logo.png", status: "added", kind: "binary", before: null, after: { sha256: "z", bytes: 2048 } },
  ],
};
const source = { id: review.session_id, team: "acme", login: "alice", seed_head: review.base, image: "ubuntu", state: "ready" };

afterEach(cleanup);

describe("the Heartbox review page", () => {
  it("shows the heartbox, its source, the bundle and manifest hashes and every change before anything is approved", () => {
    render(<HeartboxReviewView review={review} source={source} onImport={() => {}} importing={false} />);
    expect(screen.getByText(review.session_id)).toBeTruthy();
    expect(screen.getByText(/acme\/alice, started from/)).toBeTruthy();
    expect(screen.getByText(review.bundle_sha256)).toBeTruthy();
    expect(screen.getByText(review.manifest_sha256)).toBeTruthy();
    expect(screen.getByText(/2 files/)).toBeTruthy();
    expect(screen.getByText("selected.txt")).toBeTruthy();
    expect(screen.getByText(/-before\s+\+after/)).toBeTruthy();
    expect(screen.getByText(/binary, 2048 bytes/)).toBeTruthy();
  });

  it("imports only once a project is named, and sends exactly the manifest hash it showed", () => {
    const onImport = vi.fn();
    render(<HeartboxReviewView review={review} source={source} onImport={onImport} importing={false} />);
    const approve = screen.getByRole("button", { name: "Approve and import" }) as HTMLButtonElement;
    expect(approve.disabled).toBe(true);
    fireEvent.change(screen.getByRole("textbox"), { target: { value: " fixture " } });
    expect(approve.disabled).toBe(false);
    fireEvent.click(approve);
    expect(onImport).toHaveBeenCalledWith({ project: "fixture", manifest_sha256: review.manifest_sha256 });
  });

  it("offers no second import while one is under way", () => {
    render(<HeartboxReviewView review={review} source={source} onImport={() => {}} importing={true} />);
    fireEvent.change(screen.getByRole("textbox"), { target: { value: "fixture" } });
    expect((screen.getByRole("button", { name: "Approve and import" }) as HTMLButtonElement).disabled).toBe(true);
  });
});
