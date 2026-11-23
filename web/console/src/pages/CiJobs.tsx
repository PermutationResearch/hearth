import { useQuery } from "@tanstack/react-query";
import { api } from "../api";
import { ErrorNote } from "../components/ErrorNote";

type CiJob = {
  owner: string;
  repo: string;
  run_id: number;
  result: string | null;
  runner: string | null;
  vcpus: number;
  mem_mib: number;
  taken_back: number;
  started_at_unix: number | null;
  finished_at_unix: number | null;
  seconds: number | null;
};

const when = (unix: number | null) => (unix === null ? "Never started" : new Date(unix * 1000).toLocaleString());
const used = (job: CiJob) => (job.seconds === null ? "Not reported" : `${(job.seconds * job.vcpus).toLocaleString()} vCPU-seconds`);

/** Finished GitHub Actions jobs and what each used. Shown only for a team that has some. */
export function CiJobs({ team }: { team: string }) {
  const jobs = useQuery({
    queryKey: ["ci-jobs", team],
    queryFn: async () => (await api.get<{ jobs: CiJob[] }>(`/api/v1/teams/${encodeURIComponent(team)}/ci/jobs`)).jobs,
    enabled: !!team,
    retry: false,
  });
  if (!jobs.error && !jobs.data?.length) return null;
  return (
    <section aria-labelledby="ci-jobs" className="card">
      <h2 id="ci-jobs">GitHub Actions jobs</h2>
      {jobs.error && <ErrorNote error={jobs.error} what="this team's CI jobs" />}
      {jobs.data && jobs.data.length > 0 && (
        <div className="table-wrap">
          <table>
            <thead>
              <tr>
                <th scope="col">Repository</th>
                <th scope="col">Result</th>
                <th scope="col">Started</th>
                <th scope="col">Used</th>
              </tr>
            </thead>
            <tbody>
              {jobs.data.map((job) => (
                <tr key={`${job.run_id}-${job.runner ?? ""}-${job.started_at_unix ?? 0}`}>
                  <td>
                    {job.owner}/{job.repo}
                  </td>
                  <td>{job.result ?? "Unknown"}</td>
                  <td>{when(job.started_at_unix)}</td>
                  <td>{used(job)}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
    </section>
  );
}
