# Stackhand

Stackhand supervises the commands that make up a local development project. This glossary defines the language used in product documents and source code.

## Language

**Project variable**:
A public value declared in Project configuration and substituted into supported fields during resolution. It can use a Project environment file and a fallback.

**Process**:
A configured item that Stackhand supervises as a service or one-shot command.
_Avoid_: Resource, task

**Service**:
A Process that is expected to stay active until it is stopped.
_Avoid_: Daemon, long-running task

**One-shot**:
A Process that is expected to complete and exit.
_Avoid_: Job, init task

**Run**:
One execution attempt of a Process.
_Avoid_: Instance, execution instance

**Process Tree**:
The root operating-system process and the owned descendant processes for one Run.
_Avoid_: Process, child list

**Process Group**:
A named visual section that organizes Processes in a Project display. It does not change lifecycle or Dependency behavior. Always qualify the operating-system concept as an OS Process Group.
_Avoid_: Process Set, category

**Project**:
The effective set of Processes and dependencies loaded from configuration for one Stackhand session.
_Avoid_: Workspace, environment

**Desired State**:
The user's current intent for a Process to be running or stopped.
_Avoid_: Status, lifecycle state

**Automatic Restart Budget**:
The maximum number of automatic retries allowed after an initial Run.
_Avoid_: Consecutive failure count, retry count

**Project Profile**:
A named Project-wide selection. It can replace Project environment files and activate matching Process Profiles.
_Avoid_: Global Process Profile, Environment

**Process Profile**:
A named partial configuration patch that belongs to one Process. A Process Profile can change how the Process starts, what it depends on, or whether it is available.
_Avoid_: Environment

**Next Profile**:
The effective Process Profile for the next Run of a Process. The selected Project Profile activates a matching Process Profile. A rare per-Process selection overrides that match.
_Avoid_: Current profile

**Dependency**:
A startup relationship that prevents one Process from starting until another Process meets a specified condition. It does not couple their lifetimes after startup.
_Avoid_: Parent, prerequisite process

**Start Anyway**:
A one-use action that starts a Waiting Process without requiring its Dependencies. It does not change the Project or later Runs.
_Avoid_: Force start
