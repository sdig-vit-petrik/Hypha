/* One end of a topic between two processes (scripts/test-two-libraries.sh). The script
 * builds this file twice, against the full libhypha_ffi and against the minimal one, and
 * runs a publisher of one build with a subscriber of the other.
 *
 *   mixed_tiers publish <node>     prints "ready", then publishes one std_msgs/String
 *                                  every 20 ms until standard input ends
 *   mixed_tiers subscribe <node>   exits 0 once it received that message unchanged
 *
 * Both ends declare one policy for the topic, so either may come first. The publisher
 * repeats its message, so the test needs no rule about which sample a late subscriber gets.
 */
#define _POSIX_C_SOURCE 200809L

#include <poll.h>
#include <stdio.h>
#include <string.h>

#include "hypha/hypha_ffi.h"

static const char TOPIC[] = "/mixed_tiers";
static const char DATA_TYPE[] = "std_msgs/String";
static const char MD5[] = "992ce8a1687cec8c8bd883ec73ca41d1";
static const char DEFINITION[] = "string data\n";
/* The ROS 1 encoding of the text "tier": a little-endian length, then the bytes. */
static const uint8_t MESSAGE[] = {4, 0, 0, 0, 't', 'i', 'e', 'r'};
static const char POLICY[] = "mixed_tiers";
/* A bound on the run, so a lost message ends the test; no assertion reads the time. */
static const uint64_t RUN_LIMIT_NANOS = 20000000000u;

/* The policy both ends declare. A fixed payload bound keeps the topic's memory bounded. */
static HyphaQos policy(void) {
  HyphaQos qos;
  memset(&qos, 0, sizeof qos);
  qos.name = POLICY;
  qos.name_len = sizeof POLICY - 1;
  qos.max_publishers = 2;
  qos.max_subscribers = 4;
  qos.max_depth = 4;
  qos.max_payload_dynamic = 64;
  return qos;
}

static int publish(HyphaNode *node) {
  HyphaPublisherOptions options;
  memset(&options, 0, sizeof options);
  options.qos = policy();
  HyphaPublisher *publisher = NULL;
  if (hypha_publish_with_qos(node, TOPIC, sizeof TOPIC - 1, DATA_TYPE, sizeof DATA_TYPE - 1, MD5,
                             sizeof MD5 - 1, DEFINITION, sizeof DEFINITION - 1, &options,
                             &publisher) != HYPHA_STATUS_OK) {
    return 10;
  }
  puts("ready");
  fflush(stdout);
  struct pollfd input = {0, POLLIN, 0};
  for (;;) {
    HyphaLoan *loan = NULL;
    uint8_t *payload = NULL;
    if (hypha_publisher_loan_frame(publisher, sizeof MESSAGE, &loan, &payload) != HYPHA_STATUS_OK) {
      return 11;
    }
    memcpy(payload, MESSAGE, sizeof MESSAGE);
    if (hypha_loan_send(loan, -1) != HYPHA_STATUS_OK) return 12;
    /* Until the script closes standard input: it has no data, so readable means its end. */
    const int ended = poll(&input, 1, 20);
    if (ended < 0) return 13;
    if (ended > 0) break;
  }
  hypha_publisher_destroy(publisher);
  return 0;
}

static HyphaCallbackResult on_message(const HyphaDelivery *delivery, void *context) {
  int *received = context;
  const int same = delivery->payload_len == sizeof MESSAGE &&
                   memcmp(delivery->payload, MESSAGE, sizeof MESSAGE) == 0;
  *received = same ? 1 : -1;
  HyphaCallbackResult result = {HYPHA_ACTION_STOP, HYPHA_STATUS_OK};
  return result;
}

static int subscribe(HyphaNode *node) {
  HyphaSubscriberOptions options;
  memset(&options, 0, sizeof options);
  options.qos = policy();
  HyphaSubscriber *subscriber = NULL;
  if (hypha_subscribe_typed(node, TOPIC, sizeof TOPIC - 1, DATA_TYPE, sizeof DATA_TYPE - 1, MD5,
                            sizeof MD5 - 1, DEFINITION, sizeof DEFINITION - 1, &options,
                            &subscriber) != HYPHA_STATUS_OK) {
    return 20;
  }
  HyphaWaitSet *waitset = NULL;
  if (hypha_node_default_waitset(node, &waitset) != HYPHA_STATUS_OK) return 21;
  int received = 0;
  HyphaAttachment attachment;
  memset(&attachment, 0, sizeof attachment);
  attachment.kind = HYPHA_ATTACH_SUBSCRIPTION;
  attachment.context = &received;
  attachment.subscriber = subscriber;
  attachment.subscription_callback = on_message;
  HyphaAttachmentId id = 0;
  if (hypha_waitset_attach(waitset, &attachment, &id) != HYPHA_STATUS_OK) return 22;
  HyphaWaitSetRunReport report;
  memset(&report, 0, sizeof report);
  if (hypha_waitset_run(waitset, RUN_LIMIT_NANOS, &report) != HYPHA_STATUS_OK) return 23;
  if (report.status != HYPHA_STATUS_OK) return 24;
  if (received <= 0) {
    /* Say what the subscriber refused, for the log of a failed run. */
    HyphaSubscriberCounters counters;
    memset(&counters, 0, sizeof counters);
    hypha_subscriber_counters(subscriber, &counters);
    fprintf(stderr,
            "mixed_tiers: run reason %u; invalid_frame %llu corrupt_payload %llu schema_mismatch %llu "
            "invalid_timestamp %llu other_schemas %llu\n",
            report.reason, (unsigned long long)counters.invalid_frame,
            (unsigned long long)counters.corrupt_payload, (unsigned long long)counters.schema_mismatch,
            (unsigned long long)counters.invalid_timestamp, (unsigned long long)counters.other_schemas);
  }
  if (received == 0) return 25;  /* The run ended with no message. */
  if (received < 0) return 26;   /* The message arrived changed. */
  return 0;
}

int main(int argc, char **argv) {
  if (argc != 3) return 2;
  HyphaNode *node = NULL;
  if (hypha_node_create(argv[2], strlen(argv[2]), NULL, 0, NULL, &node) != HYPHA_STATUS_OK) {
    return 3;
  }
  int status = 4;
  if (strcmp(argv[1], "publish") == 0) status = publish(node);
  if (strcmp(argv[1], "subscribe") == 0) status = subscribe(node);
  hypha_node_shutdown(node);
  return status;
}
