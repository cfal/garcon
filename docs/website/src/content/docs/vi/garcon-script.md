---
title: "Garcon Script"
description: "Để trợ lý gọi các hàm của Garcon từ một cuộc trò chuyện, thử một yêu cầu nhận danh tính cuộc trò chuyện và chẩn đoán các thao tác bị chặn."
---

Garcon Script cho phép một trợ lý đang hoạt động gọi các hàm của Garcon từ một cuộc trò chuyện. Trình thực thi gốc đi kèm trình đánh giá Python. Không cần cài đặt Python hệ thống. [Quy tắc Script](/vi/permissions/#script-rules) của từng trình thực thi quyết định yêu cầu nào được chạy, phải hỏi trước hay bị từ chối.

## Thử một yêu cầu chỉ đọc {#try-a-read-only-request}

1. Mở **Cài đặt > Máy chủ > Trình thực thi** và chọn **Quyền** cạnh trình thực thi chạy cuộc trò chuyện. Local khởi đầu với quy tắc **Đặc quyền**. Mọi mẫu có sẵn trừ Tắt đều cho phép `chat_id()`.
2. Mở một cuộc trò chuyện đã lưu trên trình thực thi đó. Khi bạn muốn chỉ dẫn phù hợp với cuộc trò chuyện này, hãy chọn chỉ dẫn mở đầu tùy chọn `Script: all calls` qua **Thao tác khác > Cấu hình chỉ dẫn mở đầu**. Nó liệt kê các hàm mà quy tắc hiện tại cho phép. Các chỉ dẫn mở đầu `Script:` khác được phát hành cung cấp chỉ dẫn chuyên biệt cho Captain, tác nhân, tác vụ, tin nhắn, lịch chạy, ticket, Amp, Manager và quy trình.
3. Xác nhận trình thực thi đã sẵn sàng.
4. Nhờ trợ lý trả về ID cuộc trò chuyện của chính nó bằng Garcon Script. Phản hồi của nó phải chứa một khối duy nhất như sau.

```xml
<garcon-script>
return chat_id()
</garcon-script>
```

Trợ lý phải đặt thẻ mở và thẻ đóng trên các dòng riêng bên ngoài khối mã Markdown. Khối phải là thứ cuối cùng trong phản hồi của trợ lý, không có lời gọi công cụ nào sau nó. Một số nhà cung cấp nén văn bản được viết trước lời gọi công cụ, và một khối nằm trong văn bản đó không bao giờ đến được Garcon. Tự dán ví dụ vào ô soạn tin nhắn sẽ không thực thi nó. Đừng để lệnh cũ trong cùng phản hồi. Cập nhật tiến độ bị nén không bao giờ chạy lệnh.

## Thu thập hai đánh giá độc lập {#collect-two-independent-reviews}

Mở một cuộc trò chuyện đã lưu trong một dự án Git có một commit cần đánh giá. Giữ bản checkout ở cùng commit cho cả hai người đánh giá. Đặt `run_child_chats` thành **Cho phép** hoặc phê duyệt các lần khởi động theo **Tiêu chuẩn**. Khi bật Script, bạn luôn có thể liệt kê các cuộc trò chuyện con, theo dõi các lượt và đọc kết quả của chúng.

Hai cuộc trò chuyện con đều bắt đầu từ đầu trong dự án của cuộc trò chuyện mẹ, dùng cùng tác nhân và chế độ quyền của nhà cung cấp như cuộc trò chuyện mẹ. Ví dụ này tắt Script trong cả hai cuộc trò chuyện con. Để thực sự bảo đảm chỉ đọc, hãy dùng môi trường thực thi chỉ đọc. Chỉ riêng prompt không thể ngăn việc ghi.

Nhờ trợ lý chạy khối sau một lần, chờ cả hai báo cáo, rồi trả về một danh sách phát hiện đã khử trùng lặp với vị trí tệp và mọi khoảng trống trong phạm vi đánh giá.

```xml
<garcon-script>
scope = "Inspect HEAD with git show HEAD. Read only. Do not edit files or run tests. "
correctness = start_child_chat(
    scope + "Find correctness regressions. Cite files and lines.",
    title="Correctness review",
    script_permissions="off",
)
coverage = start_child_chat(
    scope + "Find missing test cases. Cite files and expected behavior.",
    title="Coverage review",
    script_permissions="off",
)
turns = [correctness, coverage]
watch = watch_child_turns(turns)
return {"turns": turns, "watch_id": watch["watch_id"]}
</garcon-script>
```

Mỗi lần khởi động trả về một `chat_id` và `turn_id` khi Garcon tiếp nhận công việc. Hãy giữ cả hai cặp và `watch_id`. Lệnh theo dõi chờ tối đa một giờ và gửi hai kết quả sau đó, theo thứ tự yêu cầu, kèm tiêu đề của từng cuộc trò chuyện con và toàn bộ văn bản của nó. Khi cả hai văn bản không vừa một kết quả, mỗi bên nhận phần chia bằng nhau và giữ một `next_offset`.

Với báo cáo bị cắt ngắn hoặc bị thiếu, hãy để trợ lý gọi `get_child_turn(turn)` với biên nhận đã lưu. Đọc từ byte 0 và truyền từng `next_offset` trở lại làm `offset` cho đến khi nó biến mất. Kiểm tra `status` và `incomplete` trước khi gộp các phát hiện. Hãy nêu rõ đầu ra bị thiếu. Nếu thiếu biên nhận, hãy kiểm tra `list_child_chats()` để tìm tiêu đề đánh giá và ID lượt ban đầu trước khi khởi động lại bất cứ thứ gì.

Dùng [Quy trình](/vi/workflows/) để mô phỏng và lặp lại một đánh giá với quyết định rõ ràng của con người.

## Làm việc với bất kỳ cuộc trò chuyện nào trong phạm vi {#work-with-any-chat-in-scope}

`start_chat(prompt, **options)` tạo một cuộc trò chuyện độc lập. Việc bắt đầu, tiếp tục và dừng bất kỳ cuộc trò chuyện nào đều cần `run_chats`, kể cả với một cuộc trò chuyện con trực tiếp. Một cuộc trò chuyện độc lập không có cuộc trò chuyện mẹ, bản ghi khởi chạy hay `ref`. Bỏ qua `preambles` để áp dụng mặc định cho dự án, tác nhân và thẻ của nó. Truyền `[]` nếu không muốn dùng chỉ dẫn mở đầu nào. Theo mặc định, cuộc trò chuyện con không dùng chỉ dẫn mở đầu.

`resume_chat(chat_id, prompt, **options)` bắt đầu một lượt khác trong một cuộc trò chuyện hiện có. Nó từ chối cuộc trò chuyện đang gọi. Khi đổi tác nhân, các cài đặt chế độ quyền và mức suy luận không được chỉ định sẽ được giữ nguyên nếu tác nhân mới hỗ trợ. Với mỗi cài đặt không được hỗ trợ, mặc định của tác nhân mới sẽ áp dụng. Chế độ quyền được phân giải không thể rộng hơn của bên gọi, ngay cả khi được kế thừa hay chọn theo mặc định. Cả hai lời gọi tiếp tục trả về `{chat_id, turn_id, delivery}`. Delivery là `started` hoặc `steered`. Cả hai lời gọi chấp nhận `agent_id`, `provider_id`, `endpoint_id`, `model`, `reasoning_effort` và `permission_mode`. Các cài đặt không được chỉ định vẫn giữ nguyên hiệu lực. Dùng `allow_steer=True` không kèm cài đặt để định hướng một lượt đang chạy. Bên nhận thấy ID cuộc trò chuyện của bên gửi.

Cả hai lời gọi bắt đầu chấp nhận `project_path`, `tags` và `endpoint_id`. Hãy định dạng prompt bắt đầu hoặc tiếp tục bằng `message_title`, `type`, `color` và `collapsible`. Cách trình bày chỉ ảnh hưởng đến bản ghi hội thoại. Một lần bắt đầu hoặc thay đổi cài đặt ngoài dự án của bên gọi cần một phê duyệt cho mỗi lời gọi. Một trình thực thi khác được tính là một dự án khác. Chuyển tác nhân hoặc nâng chế độ quyền của một cuộc trò chuyện có tác nhân không thể so sánh cũng cần một phê duyệt. Các tác nhân API trực tiếp ở chế độ Mặc định có thể chuyển đổi qua lại giữa chúng theo quy tắc thông thường. Chỉ bên gọi đang chạy công cụ ở chế độ bỏ qua kiểm tra quyền trên cùng trình thực thi mới có thể bỏ qua phê duyệt bổ sung. Garcon từ chối chế độ có quyền rộng hơn chế độ của bên gọi.

Dùng `watch_turns(turns, *, ref?, type?, color?, title?, collapsible?)` và `get_turn(turn, *, offset?, limit_bytes?)` để đọc chính xác các lượt trong bất kỳ cuộc trò chuyện nào thuộc phạm vi trình thực thi. Cả hai đều cần `read_chats`, kể cả với cuộc trò chuyện con của chính bạn. Chúng trả về cùng kết quả như các lời gọi dành cho cuộc trò chuyện con.

`stop_chat(chat_id)` chỉ dừng lượt đang chạy khi lời gọi bắt đầu. Nó từ chối cuộc trò chuyện đang gọi và mọi tổ tiên của nó. Các tin nhắn đang chờ bị tạm dừng.

## Bắt đầu một quy trình {#start-a-workflow}

Nhờ trợ lý gọi `list_saved_workflows()`, rồi bắt đầu ID đã chọn bằng `start_child_workflow(workflow=workflow_id, inputs=...)`. Nó cũng có thể cung cấp một quy trình đầy đủ bằng `source=`. Hãy xem lại mọi yêu cầu phê duyệt về lệnh, vị trí và chế độ quyền. Một cuộc trò chuyện có thể bắt đầu một lần chạy độc lập với lượt của chính nó. Dùng `list_child_workflows()` và `get_child_workflow(run_id)` để theo dõi nó, hoặc `stop_child_workflow(run_id)` để dừng nó.

Một quy trình gửi báo cáo cho cuộc trò chuyện khởi động nó khi hoàn tất. Nó cũng gửi một thông báo khi một bước thất bại, kết quả chưa chắc chắn hoặc giới hạn khởi chạy làm dừng tiến độ. Các câu hỏi chờ một cách âm thầm. Trợ lý có thể đọc câu hỏi đang mở và bước thất bại bằng `get_child_workflow`, trả lời bằng `answer_child_workflow` và thử lại một bước cuộc trò chuyện hoặc lệnh đủ điều kiện hai lần bằng `retry_child_workflow`. Chế độ xem lần chạy hiển thị ai đã trả lời. Hãy xem lại kết quả chưa chắc chắn, nâng giới hạn khởi chạy và phê duyệt việc bỏ qua kiểm tra quyền hoặc đích mới tại đó.

## Viết một khối {#write-a-block}

Dùng Python đồng bộ với vòng lặp có giới hạn và lời gọi hàm trực tiếp. Một `chat_id` đứng đầu có thể được truyền theo vị trí. Truyền các đối số tùy chọn khác theo từ khóa. Import, `await` và truy cập hệ thống tùy ý không khả dụng. Khi Script được bật, trợ lý có thể dùng `return list_child_chats()` để kiểm tra công việc hiện có trước khi yêu cầu một cuộc trò chuyện con khác.

Để có hàm dùng lại được và chỉ dẫn theo vai trò, hãy [nhập một chỉ dẫn mở đầu Python](/vi/preambles/#shipped-preambles). Xem [tham chiếu hàm](https://github.com/cfal/garcon/blob/main/docs/garcon-script-reference.md) để biết chữ ký và giới hạn.

## Phản hồi một cuộc trò chuyện khác {#respond-to-another-chat}

Dùng `chat_status(chat_id=target)["pending_requests"]` để kiểm tra các yêu cầu đang chờ của tác nhân. Hãy kiểm tra đầu vào công cụ trước khi dùng `answer_permission(target, request_id, "allow")` hoặc từ chối bằng `"deny"`. Với câu hỏi, hãy dùng `answer_question(target, request_id, answers)` với một mục cho mỗi câu hỏi gồm `question_id` và `option_ids`. Nếu `free_text` là true, bạn có thể gửi `text` với danh sách lựa chọn trống. Nếu `notes` là true, bạn có thể thêm `notes` vào các lựa chọn đã chọn. Hãy làm mới trạng thái nếu yêu cầu đã thay đổi.

## Nếu một yêu cầu bị kẹt {#if-a-request-stalls}

Kiểm tra [quy tắc Script](/vi/permissions/#script-rules) của trình thực thi, các phê duyệt đang chờ và kết nối bulk của trình thực thi. Một quy tắc đặt thành **Hỏi** sẽ chờ quyết định trong cuộc trò chuyện, và các lượt không có người trông coi không thể trả lời yêu cầu phê duyệt của quy tắc “Hỏi”. Một yêu cầu nêu tên một cuộc trò chuyện trên máy khác cần phạm vi Script rộng hơn. Một khối bị từ chối kết thúc bằng liên kết tới quyền của trình thực thi. Một kết quả chưa biết có thể nghĩa là một thay đổi đã xảy ra. Hãy kiểm tra cuộc trò chuyện, ticket hoặc lịch chạy đích trước khi lặp lại một thao tác ghi hoặc chuyển sang lệnh cũ. Các khối đã qua kiểm tra hợp lệ xuất hiện trong cuộc trò chuyện dưới dạng dòng **Chạy 1 Garcon Script** khi nhóm chỉ có một yêu cầu; khi mở rộng, tiêu đề là “Exec garcon-script”, đi kèm tóm tắt kết quả có giới hạn. Liên kết được chia sẻ, bản xuất và lệnh đọc CLI che nguồn script.
