import "./QueueScreen.css";

export function QueueScreen() {
  return (
    <section className="screen" aria-labelledby="heading-queue">
      <header className="screen-header">
        <h1 id="heading-queue" className="screen-title" tabIndex={-1}>
          Queue
        </h1>
      </header>
      <p className="body-text">Not ready yet</p>
    </section>
  );
}
