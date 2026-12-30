---
title: "Fork và bàn giao"
description: "Tiếp tục hoặc fork một cuộc trò chuyện và chủ động thay đổi trình thực thi của nó mà không giả định tệp dự án hay phiên gốc được sao chép."
---

Để tiếp tục trong cùng bản checkout với tác nhân khác, hãy [chuyển tác nhân trong ô soạn tin nhắn](/vi/switching-agents/). Dùng bộ chọn trình thực thi để chuyển công việc sang máy khác hoặc `/handoff` để tiếp tục trong một cuộc trò chuyện mới.

## Chuyển cuộc trò chuyện sang trình thực thi khác {#move-a-chat-to-another-executor}

1. Hoàn tất hoặc dừng lượt hiện tại. Xử lý các đầu vào trong hàng đợi và công việc đang tạm dừng trước khi chuyển.
2. Dùng bộ chọn trình thực thi cạnh bộ chọn mô hình của ô soạn tin nhắn.
3. Chọn thư mục đích trên máy đích. Duyệt các thư mục của nó hoặc chọn một đường dẫn đã ghim hay worktree.
4. Giữ tác nhân/mô hình hiện có nếu được hỗ trợ ở đó, hoặc chọn rõ một lựa chọn thay thế.
5. Xác nhận **Dùng trình thực thi này** sau khi thư mục đích được kiểm tra là hợp lệ.

Chọn thư mục đích và cài đặt của nó trong hộp thoại. Xác nhận để chuyển cuộc trò chuyện với chế độ quyền đã chọn, hoặc hủy để giữ cấu hình hiện tại. Bản nháp trong ô soạn tin nhắn của bạn vẫn giữ nguyên trong cả hai trường hợp.

Chỉ đổi mô hình sẽ giữ nguyên trình thực thi và thư mục. Khi đổi trình thực thi, đích nhận một ngữ cảnh thực thi gốc mới cùng ngữ cảnh bản ghi hội thoại được mang theo. Garcon không sao chép tệp, thay đổi Git, biến môi trường hay trạng thái đăng nhập gốc. Hãy tự push/clone hoặc đồng bộ bản checkout theo cách khác trước khi chuyển.

Một bàn giao sang trình thực thi khác sẽ bỏ các phê duyệt [Script](/vi/garcon-script/) đang chờ và quyền của phiên, đồng thời áp dụng [quy tắc Script](/vi/permissions/#script-rules) đang có hiệu lực của trình thực thi đích. Giới hạn khi khởi chạy đã lưu của cuộc trò chuyện và [quyền Script](/vi/permissions/#script-permissions-in-a-chat) của nó vẫn đi kèm cuộc trò chuyện theo các quy tắc đó. Lượt đang hoạt động giữ hạn chế Script riêng của nó cho đến khi kết thúc. Garcon từ chối chuyển một lượt quy trình đang hoạt động nếu không thể chuyển an toàn, cho đến khi lượt đó kết thúc.

## Tiếp tục trong cuộc trò chuyện mới {#continue-in-a-new-chat}

Dùng `/handoff` với một prompt tiếp nối khi bạn muốn một cuộc trò chuyện mới với ngữ cảnh đã rút gọn thay vì một phiên gốc dài hơn. Việc này khác với đổi trình thực thi của một cuộc trò chuyện hiện có. Bàn giao yêu cầu một cuộc trò chuyện đang rảnh và việc chuẩn bị ngữ cảnh phù hợp; hãy kiểm tra phần tiếp nối thu được trước khi yêu cầu nó thay đổi tệp.

## Dùng fork {#fork-instead}

Hãy fork khi cả hai hướng điều tra đều cần được giữ lại. Năng lực tích hợp quyết định việc fork gốc, fork tại một tin nhắn được chọn hay fork trong lúc một lượt đang chạy có khả dụng hay không. Fork không phải bản chụp kho mã nguồn. Hãy dùng các worktree Git riêng cho việc chỉnh sửa đồng thời. Fork từ trình duyệt và CLI kế thừa cài đặt đã lưu và chế độ quyền của cuộc trò chuyện nguồn, và thao tác fork kèm prompt từ trình duyệt sẽ xác minh cài đặt nguồn được hiển thị chưa thay đổi trước khi bắt đầu. Khi tác nhân chưa ghi điểm fork vào lịch sử gốc, **Fork mà không có lịch sử gốc?** (**Tiếp tục trong phiên mới nếu cần**) sẽ hỏi riêng về lịch sử phiên mà không thay đổi quyền.

Trong Garcon Script, `start_child_chat("Review the changes", copy_history=True)` bắt đầu một cuộc trò chuyện con được ủy quyền, kèm nội dung cuộc trò chuyện mẹ tính đến hết yêu cầu đã khởi động nó. Thao tác này yêu cầu quyền `run_child_chats` và `fork_chat` và ghi một fork trong Bản đồ trò chuyện. Các tin nhắn sau đó ở lại trong cuộc trò chuyện tương ứng của chúng.

## Lỗi và khôi phục {#failure-and-recovery}

Nếu đích ngoại tuyến hoặc thư mục/mô hình của nó không hợp lệ, hãy sửa đích đó thay vì thay bằng Local. Sau một bàn giao bị gián đoạn, hãy kiểm tra trình thực thi, dự án và bản ghi hội thoại đã lưu của cuộc trò chuyện trước khi gửi lại. Phản hồi bị mất không chứng minh quyền sở hữu vẫn ở nguồn.

Cuộc trò chuyện Shell có thể bàn giao cho tác nhân AI kèm lịch sử lệnh. Bàn giao vào Shell, kể cả chuyển trình thực thi, bị từ chối; hãy bắt đầu một cuộc trò chuyện Shell mới thay thế.
